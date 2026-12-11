//! 100% Original procedural BedWars world suite for RustMC (`a05777MC`):
//! **18 distinct themed worlds generating 36 balanced arena configs** across all 6 BedWars modes
//! (`Solo`, `Doubles`, `Trios`, `Quads`, `4v4`, `Rush`).

pub mod primitives;
pub mod themes_eight;
pub mod themes_four;
pub mod themes_two;

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::generator::EmptyGenerator;
use crate::world::World;
use primitives::{
    build_waiting_lobby, is_full_standable_solid, requires_solid_deck_foundation, BuiltTeam,
    MapCanvas,
};
use rustmc_types::{BlockPos, BlockState, Difficulty, Dimension};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::Arc;

/// Arena configuration variant exported as `<id>.toml` referencing one of the 18 original worlds.
#[derive(Copy, Clone, Debug)]
pub struct ArenaVariantSpec {
    pub id: &'static str,
    pub display_name: &'static str,
    pub mode: &'static str,
    pub min_players: usize,
    pub max_players: usize,
    pub team_size: usize,
    pub world_name: &'static str,
}

/// Complete specification of one original themed BedWars `.mca` world and its TOML variants.
#[derive(Copy, Clone, Debug)]
pub struct OriginalWorldSpec {
    pub slug: &'static str,
    pub zh_name: &'static str,
    pub en_name: &'static str,
    pub team_count: usize,
    pub layout_label: &'static str,
    pub theme_summary: &'static str,
    pub has_rush_variant: bool,
    pub variants: &'static [ArenaVariantSpec],
}

/// All 18 original themed BedWars worlds generating all 36 arena configs.
pub const ALL_ORIGINAL_WORLDS: &[OriginalWorldSpec] = &[
    // ==================== A. 8-Team Worlds (8 Worlds -> 18 Arena Configs) ====================
    OriginalWorldSpec {
        slug: "sunspire",
        zh_name: "耀日尖塔",
        en_name: "Sunspire",
        team_count: 8,
        layout_label: "8-Team Paired Side-Rush",
        theme_summary: "Sunlit Mediterranean sandstone & warm terracotta citadel with gilded sun-clocktower spire and oasis palm diamond islands",
        has_rush_variant: true,
        variants: &[
            ArenaVariantSpec {
                id: "sunspire",
                display_name: "耀日尖塔 (Sunspire)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_sunspire",
            },
            ArenaVariantSpec {
                id: "sunspire_doubles",
                display_name: "耀日尖塔 (Sunspire)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_sunspire_doubles",
            },
            ArenaVariantSpec {
                id: "rush_sunspire",
                display_name: "极速 · 耀日尖塔 (Sunspire Rush)",
                mode: "rush",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_rush_sunspire",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "jade_pagoda",
        zh_name: "翠竹亭台",
        en_name: "Jade Pagoda",
        team_count: 8,
        layout_label: "8-Team Octagonal Balanced",
        theme_summary: "Misty East Asian sanctuary with curved multi-tiered prismarine & dark-oak pagodas, bamboo groves, and lantern shrines",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "jade_pagoda",
                display_name: "翠竹亭台 (Jade Pagoda)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_jade_pagoda",
            },
            ArenaVariantSpec {
                id: "jade_pagoda_doubles",
                display_name: "翠竹亭台 (Jade Pagoda)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_jade_pagoda_doubles",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "frostfjord",
        zh_name: "霜雪峡湾",
        en_name: "Frostfjord",
        team_count: 8,
        layout_label: "8-Team Paired Side-Rush",
        theme_summary: "Nordic pine & packed-ice harbor with snow-capped spruce longhouses, hanging icicles, rune-stone islands, and Viking watchtower",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "frostfjord",
                display_name: "霜雪峡湾 (Frostfjord)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_frostfjord",
            },
            ArenaVariantSpec {
                id: "frostfjord_doubles",
                display_name: "霜雪峡湾 (Frostfjord)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_frostfjord_doubles",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "clockwork_foundry",
        zh_name: "发条工坊",
        en_name: "Clockwork Foundry",
        team_count: 8,
        layout_label: "8-Team Ultra-Fast Rush",
        theme_summary: "Steampunk brick-and-iron skyworks with giant interlocking cogwheels, glowing redstone-lamp reactor, and crane gantry diamond islands",
        has_rush_variant: true,
        variants: &[
            ArenaVariantSpec {
                id: "clockwork_foundry",
                display_name: "发条工坊 (Clockwork Foundry)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_clockwork_foundry",
            },
            ArenaVariantSpec {
                id: "clockwork_foundry_doubles",
                display_name: "发条工坊 (Clockwork Foundry)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_clockwork_foundry_doubles",
            },
            ArenaVariantSpec {
                id: "rush_clockwork",
                display_name: "极速 · 发条工坊 (Clockwork Rush)",
                mode: "rush",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_rush_clockwork",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "coral_atoll",
        zh_name: "珊瑚环礁",
        en_name: "Coral Atoll",
        team_count: 8,
        layout_label: "8-Team Octagonal Semi-Mid Ring",
        theme_summary: "Tropical prismarine & turquoise coral reef with multi-color sculpted coral fans and sunken prismarine skylight temple",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "coral_atoll",
                display_name: "珊瑚环礁 (Coral Atoll)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_coral_atoll",
            },
            ArenaVariantSpec {
                id: "coral_atoll_doubles",
                display_name: "珊瑚环礁 (Coral Atoll)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_coral_atoll_doubles",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "sakura_shrine",
        zh_name: "落樱神社",
        en_name: "Sakura Shrine",
        team_count: 8,
        layout_label: "8-Team Paired Side-Rush",
        theme_summary: "Spring hillside shrine with vermilion torii gates, quartz & dark-oak pavilions, cherry-blossom trees, and tiered zen courtyard",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "sakura_shrine",
                display_name: "落樱神社 (Sakura Shrine)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_sakura_shrine",
            },
            ArenaVariantSpec {
                id: "sakura_shrine_doubles",
                display_name: "落樱神社 (Sakura Shrine)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_sakura_shrine_doubles",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "ember_caldera",
        zh_name: "余烬火山口",
        en_name: "Ember Caldera",
        team_count: 8,
        layout_label: "8-Team Vertical Crater Rim",
        theme_summary: "Basalt & obsidian volcanic caldera with sealed magma veins beneath stained glass, elevated crater rim, and obsidian arches",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "ember_caldera",
                display_name: "余烬火山口 (Ember Caldera)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_ember_caldera",
            },
            ArenaVariantSpec {
                id: "ember_caldera_doubles",
                display_name: "余烬火山口 (Ember Caldera)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_ember_caldera_doubles",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "windmill_vale",
        zh_name: "风车山谷",
        en_name: "Windmill Vale",
        team_count: 8,
        layout_label: "8-Team Octagonal Balanced",
        theme_summary: "Pastoral sky-meadows with timber-and-cobble cottages, 4 angled-sail wooden windmills, cobblestone aqueduct, and grand barn tower",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "windmill_vale",
                display_name: "风车山谷 (Windmill Vale)",
                mode: "solo",
                min_players: 2,
                max_players: 8,
                team_size: 1,
                world_name: "arena_windmill_vale",
            },
            ArenaVariantSpec {
                id: "windmill_vale_doubles",
                display_name: "风车山谷 (Windmill Vale)",
                mode: "doubles",
                min_players: 4,
                max_players: 16,
                team_size: 2,
                world_name: "arena_windmill_vale_doubles",
            },
        ],
    },
    // ==================== B. 4-Team Worlds (6 Worlds -> 13 Arena Configs) ====================
    OriginalWorldSpec {
        slug: "invasion",
        zh_name: "星际前哨",
        en_name: "Invasion",
        team_count: 4,
        layout_label: "4-Team Cardinal Orbital",
        theme_summary: "Upgraded sci-fi orbital station with tapered asteroid crags, cyan-glass command domes, hovering multi-ring UFO mothership, and skywalk ring",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "invasion_trios",
                display_name: "星际前哨 (Invasion)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_invasion_trios",
            },
            ArenaVariantSpec {
                id: "invasion",
                display_name: "星际前哨 (Invasion)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_invasion",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "sky_citadel",
        zh_name: "云端要塞",
        en_name: "Sky Citadel",
        team_count: 4,
        layout_label: "4-Team Cardinal Fortress",
        theme_summary: "Classical marble & quartz sky-fortress with fluted columns, gilded gold & lapis dome, sweeping flying-buttress arches, and marble gazebos",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "sky_citadel_trios",
                display_name: "云端要塞 (Sky Citadel)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_sky_citadel_trios",
            },
            ArenaVariantSpec {
                id: "sky_citadel_quads",
                display_name: "云端要塞 (Sky Citadel)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_sky_citadel_quads",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "emerald_ruins",
        zh_name: "翡翠遗迹",
        en_name: "Emerald Ruins",
        team_count: 4,
        layout_label: "4-Team Cardinal Temple",
        theme_summary: "Overgrown Mesoamerican jungle temple with 3-tier step-pyramid, interior emerald chambers, rooftop duel arena, guardian skulls, and vines",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "emerald_ruins_trios",
                display_name: "翡翠遗迹 (Emerald Ruins)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_emerald_ruins_trios",
            },
            ArenaVariantSpec {
                id: "emerald_ruins_quads",
                display_name: "翡翠遗迹 (Emerald Ruins)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_emerald_ruins_quads",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "venetian_canals",
        zh_name: "水城钟楼",
        en_name: "Venetian Canals",
        team_count: 4,
        layout_label: "4-Team Cardinal Piazza",
        theme_summary: "Terracotta, brick & quartz Venetian canal piazza with safe 1-block canals, arched bridges, palazzo facades, and grand Campanile bell tower",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "venetian_canals_trios",
                display_name: "水城钟楼 (Venetian Canals)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_venetian_canals_trios",
            },
            ArenaVariantSpec {
                id: "venetian_canals_quads",
                display_name: "水城钟楼 (Venetian Canals)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_venetian_canals_quads",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "crystal_caverns",
        zh_name: "晶簇秘境",
        en_name: "Crystal Caverns",
        team_count: 4,
        layout_label: "4-Team Cardinal Geode",
        theme_summary: "Bioluminescent amethyst & cyan crystal cluster islands with diagonal glass crystal spires and glowing quartz geode cathedral",
        has_rush_variant: false,
        variants: &[
            ArenaVariantSpec {
                id: "crystal_caverns_trios",
                display_name: "晶簇秘境 (Crystal Caverns)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_crystal_caverns_trios",
            },
            ArenaVariantSpec {
                id: "crystal_caverns_quads",
                display_name: "晶簇秘境 (Crystal Caverns)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_crystal_caverns_quads",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "amber_bastion",
        zh_name: "琥珀堡垒",
        en_name: "Amber Bastion",
        team_count: 4,
        layout_label: "4-Team Cardinal Forge Keep",
        theme_summary: "Signature a05777MC Obsidian Forge war keep with amber-terracotta trim, glowstone braziers, monumental forged-anvil tower, and Rush-ready courtyards",
        has_rush_variant: true,
        variants: &[
            ArenaVariantSpec {
                id: "amber_bastion_trios",
                display_name: "琥珀堡垒 (Amber Bastion)",
                mode: "trios",
                min_players: 4,
                max_players: 12,
                team_size: 3,
                world_name: "arena_amber_bastion_trios",
            },
            ArenaVariantSpec {
                id: "amber_bastion_quads",
                display_name: "琥珀堡垒 (Amber Bastion)",
                mode: "quads",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_amber_bastion_quads",
            },
            ArenaVariantSpec {
                id: "rush_amber",
                display_name: "极速 · 琥珀堡垒 (Amber Rush)",
                mode: "rush",
                min_players: 4,
                max_players: 16,
                team_size: 4,
                world_name: "arena_rush_amber",
            },
        ],
    },
    // ==================== C. 2-Team 4v4 Worlds (4 Worlds -> 5 Arena Configs) ====================
    OriginalWorldSpec {
        slug: "twin_keeps",
        zh_name: "双城对峙",
        en_name: "Twin Keeps",
        team_count: 2,
        layout_label: "2-Team 4v4 Mirrored",
        theme_summary: "Mirrored medieval stone castles facing across a central emerald tournament bridge and twin stone diamond watchtowers",
        has_rush_variant: false,
        variants: &[ArenaVariantSpec {
            id: "twin_keeps_4v4",
            display_name: "双城对峙 (Twin Keeps)",
            mode: "4v4",
            min_players: 2,
            max_players: 8,
            team_size: 4,
            world_name: "arena_twin_keeps_4v4",
        }],
    },
    OriginalWorldSpec {
        slug: "oasis_duel",
        zh_name: "绿洲对决",
        en_name: "Oasis Duel",
        team_count: 2,
        layout_label: "2-Team 4v4 Side-by-Side",
        theme_summary: "Desert canyon oasis with striped merchant canopies, sculpted palms, terraced oasis pavilion, and twin obelisks",
        has_rush_variant: true,
        variants: &[
            ArenaVariantSpec {
                id: "oasis_duel_4v4",
                display_name: "绿洲对决 (Oasis Duel)",
                mode: "4v4",
                min_players: 2,
                max_players: 8,
                team_size: 4,
                world_name: "arena_oasis_duel_4v4",
            },
            ArenaVariantSpec {
                id: "rush_oasis_4v4",
                display_name: "极速 · 绿洲对决 (Oasis Rush)",
                mode: "rush",
                min_players: 2,
                max_players: 8,
                team_size: 4,
                world_name: "arena_rush_oasis_4v4",
            },
        ],
    },
    OriginalWorldSpec {
        slug: "glacier_rift",
        zh_name: "冰川裂谷",
        en_name: "Glacier Rift",
        team_count: 2,
        layout_label: "2-Team 4v4 Mirrored",
        theme_summary: "Twin frozen ice-ridge fortresses facing across a sweeping glacial crystal arch and packed-ice bridge flanked by snow-pine outposts",
        has_rush_variant: false,
        variants: &[ArenaVariantSpec {
            id: "glacier_rift_4v4",
            display_name: "冰川裂谷 (Glacier Rift)",
            mode: "4v4",
            min_players: 2,
            max_players: 8,
            team_size: 4,
            world_name: "arena_glacier_rift_4v4",
        }],
    },
    OriginalWorldSpec {
        slug: "crimson_sanctum",
        zh_name: "绯红圣殿",
        en_name: "Crimson Sanctum",
        team_count: 2,
        layout_label: "2-Team 4v4 Mirrored",
        theme_summary: "Nether-brick & quartz gothic cathedrals with stained-glass rose windows facing across an obsidian-and-gold sanctuary bridge",
        has_rush_variant: false,
        variants: &[ArenaVariantSpec {
            id: "crimson_sanctum_4v4",
            display_name: "绯红圣殿 (Crimson Sanctum)",
            mode: "4v4",
            min_players: 2,
            max_players: 8,
            team_size: 4,
            world_name: "arena_crimson_sanctum_4v4",
        }],
    },
];

/// Complete built geometry, coordinates, and metadata for one original BedWars world.
#[derive(Clone, Debug)]
pub struct BuiltArenaWorld {
    pub slug: &'static str,
    pub canvas: MapCanvas,
    pub deck_y: i32,
    pub min_island_y: i32,
    pub max_arena_y: i32,
    pub void_y: f64,
    pub waiting_lobby: (f64, f64, f64),
    /// Panoramic spectator vantage `(x, y, z, yaw, pitch)` offset cleanly from Mid to frame the centerpiece.
    pub spectator_spawn: (f64, f64, f64, f32, f32),
    pub bounds_min: BlockPos,
    pub bounds_max: BlockPos,
    pub teams: Vec<BuiltTeam>,
    pub diamond_generators: Vec<(f64, f64, f64)>,
    pub emerald_generators: Vec<(f64, f64, f64)>,
    pub is_rush_world: bool,
    pub base_radius: f64,
    pub mid_radius: f64,
    pub diamond_radius: f64,
    pub mid_center: (i32, i32),
}

/// Quantitative audit report returned after building & verifying a single original world.
#[derive(Clone, Debug)]
pub struct BuiltWorldReport {
    pub slug: &'static str,
    pub chunk_count: usize,
    pub unique_block_ids: usize,
    pub underside_depth: i32,
    pub arch_height: i32,
    pub min_mid_bridge: f64,
    pub max_mid_bridge: f64,
    pub min_diamond_bridge: f64,
    pub max_diamond_bridge: f64,
    pub min_dia_mid_bridge: f64,
    pub max_dia_mid_bridge: f64,
    pub min_neighbor_gap: f64,
    pub max_neighbor_gap: f64,
    pub min_light: u8,
    pub light_zero_tiles: usize,
    pub tile_entities: usize,
    pub base_arch_blocks: usize,
    pub rush_front_margin: Option<i32>,
    pub generated_configs: Vec<String>,
}

/// Finalizes a constructed arena canvas centered at Mid `(0, 0)` by computing exact Y/XZ bounds,
/// panoramic unobstructed `spectator_spawn`, and stamping the themed sky waiting lobby.
#[allow(clippy::too_many_arguments)]
pub fn finalize_arena_world(
    slug: &'static str,
    canvas: MapCanvas,
    deck_y: i32,
    teams: Vec<BuiltTeam>,
    diamond_generators: Vec<(f64, f64, f64)>,
    emerald_generators: Vec<(f64, f64, f64)>,
    lobby_primary_glass: u8,
    lobby_accent_glass: u8,
    lobby_trim: BlockState,
    is_rush_world: bool,
    base_radius: f64,
    mid_radius: f64,
    diamond_radius: f64,
) -> BuiltArenaWorld {
    finalize_arena_world_at_mid(
        slug,
        canvas,
        deck_y,
        (0, 0),
        teams,
        diamond_generators,
        emerald_generators,
        lobby_primary_glass,
        lobby_accent_glass,
        lobby_trim,
        is_rush_world,
        base_radius,
        mid_radius,
        diamond_radius,
    )
}

/// Finalizes a constructed arena canvas with a custom Mid island center `(mid_x, mid_z)`.
#[allow(clippy::too_many_arguments)]
pub fn finalize_arena_world_at_mid(
    slug: &'static str,
    mut canvas: MapCanvas,
    deck_y: i32,
    mid_center: (i32, i32),
    teams: Vec<BuiltTeam>,
    diamond_generators: Vec<(f64, f64, f64)>,
    emerald_generators: Vec<(f64, f64, f64)>,
    lobby_primary_glass: u8,
    lobby_accent_glass: u8,
    lobby_trim: BlockState,
    is_rush_world: bool,
    base_radius: f64,
    mid_radius: f64,
    diamond_radius: f64,
) -> BuiltArenaWorld {
    let (min_island_y, max_arena_y) = canvas.y_bounds();
    let (min_x, max_x, min_z, max_z) = canvas.xz_bounds();

    // Waiting lobby floor sits at least 18 blocks above tallest Mid spire (and >= 115)
    let wl_floor_y = (max_arena_y + 18).clamp(115, 145);
    build_waiting_lobby(
        &mut canvas,
        wl_floor_y,
        10,
        lobby_primary_glass,
        lobby_accent_glass,
        lobby_trim,
    );

    let void_y_int = (min_island_y - 14).clamp(20, 42);
    let bounds_min_y = (void_y_int - 12).max(4);
    let bounds_max_y = wl_floor_y - 5;
    let margin = 18;
    let bounds_min = BlockPos::new(min_x - margin, bounds_min_y, min_z - margin);
    let bounds_max = BlockPos::new(max_x + margin, bounds_max_y, max_z + margin);

    // Panoramic offset spectator perch framing the Mid centerpiece from North-West/North!
    let spec_bx = mid_center.0;
    let spec_bz = mid_center.1 - 28;
    let mut spec_by = (deck_y + 24).min(bounds_max_y - 3);
    while spec_by < bounds_max_y - 2 {
        let mut clear = true;
        for dx in -2i32..=2 {
            for dz in -2i32..=2 {
                for dy in -1i32..=3 {
                    if !canvas.get(spec_bx + dx, spec_by + dy, spec_bz + dz).is_air() {
                        clear = false;
                        break;
                    }
                }
                if !clear {
                    break;
                }
            }
            if !clear {
                break;
            }
        }
        if clear {
            break;
        }
        spec_by += 2;
    }
    let sx = f64::from(spec_bx) + 0.5;
    let sy = f64::from(spec_by);
    let sz = f64::from(spec_bz) + 0.5;
    let target_x = f64::from(mid_center.0) + 0.5;
    let target_y = f64::from(deck_y + 5);
    let target_z = f64::from(mid_center.1) + 0.5;
    let spec_yaw = primitives::yaw_towards(sx, sz, target_x, target_z);
    let horiz = (target_x - sx).hypot(target_z - sz).max(1.0);
    let spec_pitch = (((sy - target_y).atan2(horiz).to_degrees() * 10.0).round() / 10.0) as f32;

    BuiltArenaWorld {
        slug,
        canvas,
        deck_y,
        min_island_y,
        max_arena_y,
        void_y: f64::from(void_y_int),
        waiting_lobby: (0.5, f64::from(wl_floor_y + 1), 0.5),
        spectator_spawn: (sx, sy, sz, spec_yaw, spec_pitch),
        bounds_min,
        bounds_max,
        teams,
        diamond_generators,
        emerald_generators,
        is_rush_world,
        base_radius,
        mid_radius,
        diamond_radius,
        mid_center,
    }
}

fn build_raw_world_data(slug: &str) -> Result<BuiltArenaWorld, AnvilError> {
    let built = match slug {
        // 8-Team worlds
        "sunspire" => themes_eight::build_sunspire(),
        "jade_pagoda" => themes_eight::build_jade_pagoda(),
        "frostfjord" => themes_eight::build_frostfjord(),
        "clockwork_foundry" => themes_eight::build_clockwork_foundry(),
        "coral_atoll" => themes_eight::build_coral_atoll(),
        "sakura_shrine" => themes_eight::build_sakura_shrine(),
        "ember_caldera" => themes_eight::build_ember_caldera(),
        "windmill_vale" => themes_eight::build_windmill_vale(),
        // 4-Team worlds
        "invasion" => themes_four::build_invasion(),
        "sky_citadel" => themes_four::build_sky_citadel(),
        "emerald_ruins" => themes_four::build_emerald_ruins(),
        "venetian_canals" => themes_four::build_venetian_canals(),
        "crystal_caverns" => themes_four::build_crystal_caverns(),
        "amber_bastion" => themes_four::build_amber_bastion(),
        // 2-Team 4v4 worlds
        "twin_keeps" => themes_two::build_twin_keeps(),
        "oasis_duel" => themes_two::build_oasis_duel(),
        "glacier_rift" => themes_two::build_glacier_rift(),
        "crimson_sanctum" => themes_two::build_crimson_sanctum(),
        other => {
            return Err(AnvilError::CorruptRegion(format!(
                "unknown original BedWars world slug: {other}"
            )));
        }
    };
    Ok(built)
}

/// Constructs any of the 18 original worlds by slug in memory and validates every craft,
/// symmetry, pacing, lighting, safety, and Rush clearance invariant before returning.
pub fn build_original_world_data(slug: &str) -> Result<BuiltArenaWorld, AnvilError> {
    let built = build_raw_world_data(slug)?;
    let _ = validate_built_world(&built)?;
    Ok(built)
}

/// Exact solid-block-to-solid-block bridge spacing metrics computed directly from island components.
#[derive(Copy, Clone, Debug)]
pub struct BridgeSpacingMetrics {
    pub min_mid: f64,
    pub max_mid: f64,
    pub min_dia: f64,
    pub max_dia: f64,
    pub min_dia_mid: f64,
    pub max_dia_mid: f64,
    pub min_nb: f64,
    pub max_nb: f64,
}

/// Validates every P0/P1/P2 craft, symmetry, pacing, lighting, TileEntity, safety, standability,
/// chest, and Rush bed-wrap + front-margin invariant on `built` and returns `(metrics, min_light,
/// light_zero_tiles, rush_front_margin, base_arch_blocks)`.
pub fn validate_built_world(
    built: &BuiltArenaWorld,
) -> Result<(BridgeSpacingMetrics, u8, usize, Option<i32>, usize), AnvilError> {
    let slug = built.slug;
    let fail = |msg: String| AnvilError::CorruptRegion(format!("[{slug}] {msg}"));

    // 1. Block palette richness (>= 18 unique non-air 1.8.9 block IDs)
    let unique_ids = built.canvas.unique_block_ids();
    if unique_ids.len() < 18 {
        return Err(fail(format!(
            "unique non-air block IDs {} < 18",
            unique_ids.len()
        )));
    }

    // 2. Vertical 3D craft: real sculpted underside (>= 6 blocks) & architecture (>= 10 blocks)
    let underside = built.deck_y - built.min_island_y;
    let arch_h = built.max_arena_y - built.deck_y;
    if underside < 6 {
        return Err(fail(format!("underside depth {underside} < 6 (flat pancake!)")));
    }
    if arch_h < 10 {
        return Err(fail(format!("architectural height {arch_h} < 10")));
    }

    // 3. Bounds, Void, Waiting Lobby, and Spectator Vantage separation
    if built.waiting_lobby.1 < f64::from(built.max_arena_y) + 14.0 {
        return Err(fail(format!(
            "waiting_lobby.y {} too close to max_arena_y {}",
            built.waiting_lobby.1, built.max_arena_y
        )));
    }
    if f64::from(built.bounds_max.y) > built.waiting_lobby.1 - 3.0 {
        return Err(fail(format!(
            "bounds_max.y {} must sit cleanly below waiting_lobby.y {}",
            built.bounds_max.y, built.waiting_lobby.1
        )));
    }
    if f64::from(built.bounds_min.y) >= built.void_y {
        return Err(fail(format!(
            "bounds_min.y {} must be < void_y {}",
            built.bounds_min.y, built.void_y
        )));
    }
    if built.void_y > f64::from(built.min_island_y) - 12.0 {
        return Err(fail(format!(
            "void_y {} must be at least 12 blocks below min_island_y {}",
            built.void_y, built.min_island_y
        )));
    }
    {
        let (sx, sy, sz, _, _) = built.spectator_spawn;
        let sb = BlockPos::new(sx.floor() as i32, sy.floor() as i32, sz.floor() as i32);
        if !built.canvas.get_pos(sb).is_air()
            || !built.canvas.get(sb.x, sb.y + 1, sb.z).is_air()
        {
            return Err(fail(format!("spectator_spawn at {sb:?} obstructed!")));
        }
    }

    // 4. Zero orphaned TileEntities & >= 4 themed non-chest TileEntities
    if built.canvas.block_entities.len() < 4 {
        return Err(fail(format!(
            "themed TileEntities count {} < 4",
            built.canvas.block_entities.len()
        )));
    }
    for (&pos, be) in &built.canvas.block_entities {
        let id = built.canvas.get_pos(pos).block_id();
        let valid = match be.id.as_str() {
            "FlowerPot" => id == block::FLOWER_POT,
            "Skull" => id == block::SKULL,
            "Sign" => id == block::STANDING_SIGN || id == block::WALL_SIGN,
            "Banner" => id == block::STANDING_BANNER || id == block::WALL_BANNER,
            _ => id != block::AIR,
        };
        if !valid {
            return Err(fail(format!(
                "orphaned TileEntity {} at {pos:?} (actual block_id={id})",
                be.id
            )));
        }
    }

    // 5. Block-level P0 integrity:
    //    - Zero unsealed lava
    //    - Zero deep water (>1 block) & zero uncapped water touching horizontal air
    //    - Zero floating/clipped standing banners (176)
    //    - Zero floating vines (106)
    //    - Zero stacked/melting snow layers (78)
    //    - Zero illegal flower soil (37/38)
    //    - Zero floating dy=+1 grounded structural foundations over void or columns standing on water!
    let wl_cut_y = (built.waiting_lobby.1 as i32) - 4;
    for (&pos, &state) in &built.canvas.blocks {
        if pos.y >= wl_cut_y {
            continue;
        }
        let id = state.block_id();
        if id == block::LAVA || id == block::FLOWING_LAVA {
            let above = built.canvas.get(pos.x, pos.y + 1, pos.z).block_id();
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(above) || !block::is_solid(below) {
                return Err(fail(format!("unsealed lava vertically at {pos:?}")));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = built.canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::LAVA && !block::is_solid(nb) {
                    return Err(fail(format!("unsealed lava laterally at {pos:?}")));
                }
            }
        } else if id == block::WATER || id == block::FLOWING_WATER {
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below) {
                return Err(fail(format!(
                    "deep/unsupported water (>1 block deep) at {pos:?} (below={below})"
                )));
            }
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = built.canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                if nb != block::WATER && nb != block::FLOWING_WATER && !block::is_solid(nb) {
                    return Err(fail(format!(
                        "uncapped water spilling into air at {pos:?} toward ({dx},{dz}) (nb={nb})"
                    )));
                }
            }
        } else if id == block::STANDING_BANNER {
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            let above = built.canvas.get(pos.x, pos.y + 1, pos.z);
            if !is_full_standable_solid(below) {
                return Err(fail(format!(
                    "floating/unsupported standing banner at {pos:?} (below={below})"
                )));
            }
            if !above.is_air() {
                return Err(fail(format!(
                    "standing banner clipped into solid block at {pos:?} (above={above:?})"
                )));
            }
        } else if id == block::VINE {
            let meta = state.metadata() & 0x0F;
            if meta == 0 {
                return Err(fail(format!("vine at {pos:?} has empty attachment mask 0")));
            }
            let checks = [
                (1u8, 0, 1),  // South (+Z)
                (2u8, -1, 0), // West (-X)
                (4u8, 0, -1), // North (-Z)
                (8u8, 1, 0),  // East (+X)
            ];
            let mut attached = false;
            for (bit, dx, dz) in checks {
                if (meta & bit) != 0 {
                    let nb = built.canvas.get(pos.x + dx, pos.y, pos.z + dz).block_id();
                    if !block::is_solid(nb) {
                        return Err(fail(format!(
                            "floating vine at {pos:?} (meta={meta}) missing solid neighbor at ({dx},{dz}) (found {nb})"
                        )));
                    }
                    attached = true;
                }
            }
            if !attached {
                return Err(fail(format!("unattached vine at {pos:?}")));
            }
        } else if id == block::SNOW_LAYER {
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if !block::is_solid(below)
                || below == block::SNOW_LAYER
                || block::light_emission(below) > 0
            {
                return Err(fail(format!(
                    "invalid/stacked/melting snow layer at {pos:?} (below={below}, emit={})",
                    block::light_emission(below)
                )));
            }
        } else if id == block::RED_FLOWER || id == block::YELLOW_FLOWER {
            let below = built.canvas.get(pos.x, pos.y - 1, pos.z).block_id();
            if below != block::GRASS && below != block::DIRT {
                return Err(fail(format!(
                    "illegal flower soil at {pos:?} (below={below}, must be GRASS/DIRT)"
                )));
            }
        } else if requires_solid_deck_foundation(id) {
            // Determine local play-island deck_y (Mid, Team Bases, or elevated Diamond Islands).
            // Skip distant scenic sky outcrops whose decks sit at deck_y + 4..5 (where y=65 is underside rock).
            let dia_match = built.diamond_generators.iter().find(|&&(gx, _, gz)| {
                (f64::from(pos.x) - gx).hypot(f64::from(pos.z) - gz) <= built.diamond_radius + 3.5
            });
            let on_mid = (f64::from(pos.x - built.mid_center.0))
                .hypot(f64::from(pos.z - built.mid_center.1))
                <= built.mid_radius + 4.5;
            let on_base = built.teams.iter().any(|t| {
                (f64::from(pos.x - t.base_center.0)).hypot(f64::from(pos.z - t.base_center.1))
                    <= built.base_radius + 5.5
            });
            let local_deck_y = if let Some(&(_, gy, _)) = dia_match {
                Some((gy.floor() as i32) - 1)
            } else if on_mid || on_base {
                Some(built.deck_y)
            } else {
                None
            };

            if let Some(local_deck_y) = local_deck_y {
                if pos.y == local_deck_y + 1 {
                    let below = built.canvas.get(pos.x, local_deck_y, pos.z).block_id();
                    let under = built.canvas.get(pos.x, local_deck_y - 1, pos.z).block_id();
                    let above = built.canvas.get(pos.x, local_deck_y + 2, pos.z).block_id();
                    if below == block::WATER || below == block::FLOWING_WATER {
                        // Allow flat 1-block-high arch bridge decks over canals (where dy=+2 is open air),
                        // but forbid any vertical column/wall/post standing directly on water!
                        if block::is_solid(above) {
                            return Err(fail(format!(
                                "structural column standing on WATER at {pos:?} (id={id}, above={above})"
                            )));
                        }
                    } else if !block::is_solid(below) || !block::is_solid(under) {
                        return Err(fail(format!(
                            "floating dy=+1 architectural foundation over void at {pos:?} (deck={local_deck_y}, id={id}, below={below}, under={under})"
                        )));
                    }
                }
            }
        }
    }

    // 6. Standability helper
    let check_stand = |label: &str, x: f64, y: f64, z: f64| -> Result<(), AnvilError> {
        let bx = x.floor() as i32;
        let by = y.floor() as i32;
        let bz = z.floor() as i32;
        let below = built.canvas.get(bx, by - 1, bz).block_id();
        let feet = built.canvas.get(bx, by, bz);
        let head = built.canvas.get(bx, by + 1, bz);
        if !is_full_standable_solid(below) {
            return Err(fail(format!(
                "{label} at ({x},{y},{z}) lacks full solid floor (found block {below})"
            )));
        }
        if !feet.is_air() || !head.is_air() {
            return Err(fail(format!(
                "{label} at ({x},{y},{z}) obstructed (feet={feet:?}, head={head:?})"
            )));
        }
        Ok(())
    };

    check_stand(
        "waiting_lobby",
        built.waiting_lobby.0,
        built.waiting_lobby.1,
        built.waiting_lobby.2,
    )?;

    for (i, &(x, y, z)) in built.diamond_generators.iter().enumerate() {
        check_stand(&format!("diamond_gen[{i}]"), x, y, z)?;
    }
    for (i, &(x, y, z)) in built.emerald_generators.iter().enumerate() {
        check_stand(&format!("emerald_gen[{i}]"), x, y, z)?;
    }

    // 7. Per-team standability, bed, chests, and Rush 3-layer BFS wrap + front_margin >= 1
    let mut min_rush_front_margin: Option<i32> = None;
    for team in &built.teams {
        check_stand(
            &format!("{} spawn", team.color),
            team.spawn.0,
            team.spawn.1,
            team.spawn.2,
        )?;
        check_stand(
            &format!("{} forge", team.color),
            team.forge.0,
            team.forge.1,
            team.forge.2,
        )?;
        check_stand(
            &format!("{} shop_npc", team.color),
            team.shop_npc.0,
            team.shop_npc.1,
            team.shop_npc.2,
        )?;
        check_stand(
            &format!("{} upgrade_npc", team.color),
            team.upgrade_npc.0,
            team.upgrade_npc.1,
            team.upgrade_npc.2,
        )?;

        let foot_s = built.canvas.get_pos(team.bed_foot);
        let head_s = built.canvas.get_pos(team.bed_head);
        if foot_s.block_id() != block::BED
            || head_s.block_id() != block::BED
            || (foot_s.metadata() & 0x08) != 0
            || (head_s.metadata() & 0x08) != 0x08
        {
            return Err(fail(format!(
                "{} bed invalid: foot={foot_s:?}, head={head_s:?}",
                team.color
            )));
        }
        for &bp in &[team.bed_foot, team.bed_head] {
            if !is_full_standable_solid(built.canvas.get(bp.x, bp.y - 1, bp.z).block_id()) {
                return Err(fail(format!("{} bed {bp:?} not on solid floor", team.color)));
            }
            for dy in 1..=3 {
                if !built.canvas.get(bp.x, bp.y + dy, bp.z).is_air() {
                    return Err(fail(format!(
                        "{} bed {bp:?} lacks >=3 air above (dy={dy})",
                        team.color
                    )));
                }
            }
        }

        // Verify Rush 3-layer BFS wrap clearance (58/58 blocks) AND front_margin >= 1!
        if built.is_rush_world {
            let mut visited: HashSet<BlockPos> = [team.bed_foot, team.bed_head].into_iter().collect();
            let mut q: VecDeque<(BlockPos, u8)> = VecDeque::new();
            q.push_back((team.bed_foot, 0));
            q.push_back((team.bed_head, 0));
            let min_y = team.bed_foot.y.min(team.bed_head.y);
            let mut shell_count = 0usize;
            while let Some((p, dist)) = q.pop_front() {
                if dist >= 3 {
                    continue;
                }
                for (dx, dy, dz) in [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)] {
                    let nb = BlockPos::new(p.x + dx, p.y + dy, p.z + dz);
                    if nb.y < min_y || !visited.insert(nb) {
                        continue;
                    }
                    if !built.canvas.get_pos(nb).is_air() {
                        return Err(fail(format!(
                            "Rush bed wrap obstructed at {nb:?} (layer {}) for team {}",
                            dist + 1,
                            team.color
                        )));
                    }
                    shell_count += 1;
                    q.push_back((nb, dist + 1));
                }
            }
            if shell_count != 58 {
                return Err(fail(format!(
                    "Rush bed wrap shell count {shell_count} != 58 for team {}",
                    team.color
                )));
            }
            // Compute exact walkable front margin ahead of Layer-3 glass along team's forward axis!
            let f_head = (team.bed_head.x - team.frame.ox) * team.frame.fx
                + (team.bed_head.z - team.frame.oz) * team.frame.fz;
            let l3_front_f = f_head + 3;
            let mut margin = 0i32;
            for step in 1i32..=6 {
                let f_check = l3_front_f + step;
                let row_ok = (-1i32..=1).all(|s| {
                    is_full_standable_solid(team.frame.get(&built.canvas, f_check, 0, s).block_id())
                        && team.frame.get(&built.canvas, f_check, 1, s).is_air()
                        && team.frame.get(&built.canvas, f_check, 2, s).is_air()
                });
                if row_ok {
                    margin += 1;
                } else {
                    break;
                }
            }
            if margin < 1 {
                return Err(fail(format!(
                    "Rush front_margin={margin} < 1 ahead of Layer-3 glass for team {}",
                    team.color
                )));
            }
            min_rush_front_margin = Some(match min_rush_front_margin {
                Some(prev) => prev.min(margin),
                None => margin,
            });
        }

        // Verify both CHEST (54) and ENDER_CHEST (130) exist near team spawn with valid meta 2..=5 & air above
        let sx = team.spawn.0.floor() as i32;
        let sy = team.spawn.1.floor() as i32;
        let sz = team.spawn.2.floor() as i32;
        let mut found_chest = false;
        let mut found_echest = false;
        for dx in -12..=12 {
            for dy in -2..=3 {
                for dz in -12..=12 {
                    let p = BlockPos::new(sx + dx, sy + dy, sz + dz);
                    let st = built.canvas.get_pos(p);
                    if st.block_id() == block::CHEST || st.block_id() == block::ENDER_CHEST {
                        if !(2..=5).contains(&st.metadata()) {
                            return Err(fail(format!(
                                "{} chest at {p:?} has invalid facing meta {}",
                                team.color,
                                st.metadata()
                            )));
                        }
                        if !built.canvas.get(p.x, p.y + 1, p.z).is_air() {
                            return Err(fail(format!(
                                "{} chest at {p:?} obstructed above",
                                team.color
                            )));
                        }
                        if st.block_id() == block::CHEST {
                            found_chest = true;
                        } else {
                            found_echest = true;
                        }
                    }
                }
            }
        }
        if !found_chest || !found_echest {
            return Err(fail(format!(
                "{} base missing chest={found_chest} or ender_chest={found_echest}",
                team.color
            )));
        }
    }

    // 8. Exact solid-block-to-solid-block bridge pacing & symmetry verification (<= 0.6 spread!)
    let spacing = compute_exact_bridge_metrics(built)?;
    if spacing.max_mid - spacing.min_mid > 0.65 {
        return Err(fail(format!(
            "Mid edge-to-edge symmetry spread too large: {:.2}..{:.2} (spread {:.2})",
            spacing.min_mid,
            spacing.max_mid,
            spacing.max_mid - spacing.min_mid
        )));
    }
    if spacing.max_dia - spacing.min_dia > 0.65 {
        return Err(fail(format!(
            "Diamond edge-to-edge symmetry spread too large: {:.2}..{:.2} (spread {:.2})",
            spacing.min_dia,
            spacing.max_dia,
            spacing.max_dia - spacing.min_dia
        )));
    }
    if spacing.max_nb - spacing.min_nb > 0.65 {
        return Err(fail(format!(
            "Neighbor edge-to-edge symmetry spread too large: {:.2}..{:.2} (spread {:.2})",
            spacing.min_nb,
            spacing.max_nb,
            spacing.max_nb - spacing.min_nb
        )));
    }
    if built.teams.len() == 8 && spacing.max_dia_mid > 45.0 {
        return Err(fail(format!(
            "8-team Dia<->Mid bridge {:.1} > 45.0 (dead-end outer corner diamond!)",
            spacing.max_dia_mid
        )));
    }
    if built.teams.len() == 2 {
        if spacing.max_dia > 30.0 {
            return Err(fail(format!(
                "4v4 Team<->Dia bridge {:.1} > 30.0 (too far!)",
                spacing.max_dia
            )));
        }
        if !(27.0..=35.0).contains(&spacing.min_mid) || !(27.0..=35.0).contains(&spacing.max_mid) {
            return Err(fail(format!(
                "4v4 Team<->Mid bridge {:.1}..{:.1} outside [27, 35]",
                spacing.min_mid, spacing.max_mid
            )));
        }
        if !(19.5..=29.0).contains(&spacing.min_dia_mid)
            || !(19.5..=29.0).contains(&spacing.max_dia_mid)
        {
            return Err(fail(format!(
                "4v4 Dia<->Mid bridge {:.1}..{:.1} outside [19.5, 29]",
                spacing.min_dia_mid, spacing.max_dia_mid
            )));
        }
    }

    // 9. Real flushed chunk lighting audit: min_light >= 8 on all standable arena tiles, ZERO light=0!
    let (min_light, light_zero_tiles, worst_pos) = audit_world_lighting(built);
    if light_zero_tiles > 0 || min_light < 8 {
        return Err(fail(format!(
            "lighting audit failed: min_light={min_light} (<8), light_zero_tiles={light_zero_tiles}, worst_pos={worst_pos:?}"
        )));
    }

    // 10. Base architectural density check (>= 150 non-air dy>=1 blocks per base so no sparse bases!)
    let base_arch_blocks = extract_base_arch_voxels(built).len();
    if base_arch_blocks < 150 {
        return Err(fail(format!(
            "base architecture too sparse: {base_arch_blocks} < 150 blocks"
        )));
    }

    Ok((
        spacing,
        min_light,
        light_zero_tiles,
        min_rush_front_margin,
        base_arch_blocks,
    ))
}

/// Flushes `built.canvas` into an in-memory [`World`], runs `recalculate_all_lighting()`, and
/// scans every standable arena surface tile below the waiting lobby for `(min_light, light_zero_count, worst_pos)`.
pub fn audit_world_lighting(built: &BuiltArenaWorld) -> (u8, usize, Option<BlockPos>) {
    let world = World::new(
        format!("audit_{}", built.slug),
        Arc::new(EmptyGenerator::new()),
        None,
        Difficulty::Normal,
        Dimension::Overworld,
    );
    built.canvas.flush_to_world(&world);
    let wl_cut_y = (built.waiting_lobby.1 as i32) - 4;

    let mut min_light = 15u8;
    let mut zero_count = 0usize;
    let mut worst_pos = None;

    for (&pos, &state) in &built.canvas.blocks {
        if pos.y >= wl_cut_y || pos.y < built.deck_y {
            continue;
        }
        if !is_full_standable_solid(state.block_id()) {
            continue;
        }
        if !built.canvas.get(pos.x, pos.y + 1, pos.z).is_air()
            || !built.canvas.get(pos.x, pos.y + 2, pos.z).is_air()
        {
            continue;
        }
        let feet = BlockPos::new(pos.x, pos.y + 1, pos.z);
        let (sky, blk) = world.get_light_levels(feet);
        let eff = sky.max(blk);
        if eff == 0 {
            zero_count += 1;
        }
        if eff < min_light {
            min_light = eff;
            worst_pos = Some(feet);
        }
    }
    (min_light, zero_count, worst_pos)
}

/// Computes exact 2D connected-component solid-block-to-solid-block Euclidean void bridge gaps
/// across all team bases, diamond islands, and Mid.
pub fn compute_exact_bridge_metrics(
    built: &BuiltArenaWorld,
) -> Result<BridgeSpacingMetrics, AnvilError> {
    let fail = |msg: String| AnvilError::CorruptRegion(format!("[{}] {msg}", built.slug));
    let mut deck_cells: HashSet<(i32, i32)> = HashSet::new();
    for (&pos, &state) in &built.canvas.blocks {
        if (built.deck_y - 1..=built.deck_y + 2).contains(&pos.y)
            && block::is_solid(state.block_id())
        {
            deck_cells.insert((pos.x, pos.z));
        }
    }

    // 4-connected flood-fill to isolate each physical island footprint cleanly
    let mut comp_of: HashMap<(i32, i32), usize> = HashMap::new();
    let mut comps: Vec<Vec<(i32, i32)>> = Vec::new();
    for &start in &deck_cells {
        if comp_of.contains_key(&start) {
            continue;
        }
        let cid = comps.len();
        let mut q = VecDeque::new();
        let mut pts = Vec::new();
        comp_of.insert(start, cid);
        q.push_back(start);
        while let Some((x, z)) = q.pop_front() {
            pts.push((x, z));
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = (x + dx, z + dz);
                if deck_cells.contains(&nb) && !comp_of.contains_key(&nb) {
                    comp_of.insert(nb, cid);
                    q.push_back(nb);
                }
            }
        }
        comps.push(pts);
    }

    // Extract boundary cells of each component for fast exact Euclidean distance queries
    let boundaries: Vec<Vec<(i32, i32)>> = comps
        .iter()
        .map(|pts| {
            pts.iter()
                .copied()
                .filter(|&(x, z)| {
                    [(1, 0), (-1, 0), (0, 1), (0, -1)]
                        .iter()
                        .any(|&(dx, dz)| !deck_cells.contains(&(x + dx, z + dz)))
                })
                .collect()
        })
        .collect();

    let find_comp = |cx: i32, cz: i32, label: &str| -> Result<usize, AnvilError> {
        if let Some(&cid) = comp_of.get(&(cx, cz)) {
            return Ok(cid);
        }
        for r in 1i32..=6 {
            for dx in -r..=r {
                for dz in -r..=r {
                    if let Some(&cid) = comp_of.get(&(cx + dx, cz + dz)) {
                        return Ok(cid);
                    }
                }
            }
        }
        Err(fail(format!(
            "island component not found near ({cx},{cz}) for {label}"
        )))
    };

    let edge_dist = |a: usize, b: usize| -> f64 {
        let mut best_sq = i64::MAX;
        for &(ax, az) in &boundaries[a] {
            for &(bx, bz) in &boundaries[b] {
                let d2 = i64::from(ax - bx).pow(2) + i64::from(az - bz).pow(2);
                if d2 < best_sq {
                    best_sq = d2;
                }
            }
        }
        (best_sq as f64).sqrt()
    };

    let mid_cid = find_comp(built.mid_center.0, built.mid_center.1, "mid")?;
    let team_cids: Vec<usize> = built
        .teams
        .iter()
        .map(|t| find_comp(t.base_center.0, t.base_center.1, t.color))
        .collect::<Result<Vec<_>, _>>()?;
    let dia_cids: Vec<usize> = built
        .diamond_generators
        .iter()
        .enumerate()
        .map(|(i, &(dx, _, dz))| {
            find_comp(dx.floor() as i32, dz.floor() as i32, &format!("dia[{i}]"))
        })
        .collect::<Result<Vec<_>, _>>()?;

    let mut min_mid = f64::INFINITY;
    let mut max_mid = 0.0f64;
    let mut min_dia = f64::INFINITY;
    let mut max_dia = 0.0f64;
    let mut min_nb = f64::INFINITY;
    let mut max_nb = 0.0f64;

    for (i, &tcid) in team_cids.iter().enumerate() {
        let md = edge_dist(tcid, mid_cid);
        min_mid = min_mid.min(md);
        max_mid = max_mid.max(md);

        let dd = dia_cids
            .iter()
            .map(|&dcid| edge_dist(tcid, dcid))
            .fold(f64::INFINITY, f64::min);
        min_dia = min_dia.min(dd);
        max_dia = max_dia.max(dd);

        let nd = team_cids
            .iter()
            .enumerate()
            .filter(|&(j, _)| j != i)
            .map(|(_, &ocid)| edge_dist(tcid, ocid))
            .fold(f64::INFINITY, f64::min);
        min_nb = min_nb.min(nd);
        max_nb = max_nb.max(nd);
    }

    let mut min_dia_mid = f64::INFINITY;
    let mut max_dia_mid = 0.0f64;
    for &dcid in &dia_cids {
        let dmd = edge_dist(dcid, mid_cid);
        min_dia_mid = min_dia_mid.min(dmd);
        max_dia_mid = max_dia_mid.max(dmd);
    }

    Ok(BridgeSpacingMetrics {
        min_mid,
        max_mid,
        min_dia,
        max_dia,
        min_dia_mid,
        max_dia_mid,
        min_nb,
        max_nb,
    })
}

/// Extracts Team 0's canonical local-frame `(f, dy, s)` non-air base architecture voxels (`dy >= 1`).
pub fn extract_base_arch_voxels(built: &BuiltArenaWorld) -> HashSet<(i32, i32, i32)> {
    let mut out = HashSet::new();
    let Some(t0) = built.teams.first() else {
        return out;
    };
    let wl_cut_y = (built.waiting_lobby.1 as i32) - 4;
    for f in -13i32..=13 {
        for s in -13i32..=13 {
            for dy in 1i32..=26 {
                let p = t0.frame.pos(f, dy, s);
                if p.y >= wl_cut_y {
                    continue;
                }
                if !built.canvas.get_pos(p).is_air() {
                    out.insert((f, dy, s));
                }
            }
        }
    }
    out
}

/// Extracts Diamond 0's canonical local `(dx, dy, dz)` non-air architecture voxels (`dy >= 1`).
pub fn extract_dia_arch_voxels(built: &BuiltArenaWorld) -> HashSet<(i32, i32, i32)> {
    let mut out = HashSet::new();
    let Some(&(gx, gy, gz)) = built.diamond_generators.first() else {
        return out;
    };
    let cx = gx.floor() as i32;
    let deck_y = (gy.floor() as i32) - 1;
    let cz = gz.floor() as i32;
    let wl_cut_y = (built.waiting_lobby.1 as i32) - 4;
    for dx in -8i32..=8 {
        for dz in -8i32..=8 {
            for dy in 1i32..=22 {
                let y = deck_y + dy;
                if y >= wl_cut_y {
                    continue;
                }
                if !built.canvas.get(cx + dx, y, cz + dz).is_air() {
                    out.insert((dx, dy, dz));
                }
            }
        }
    }
    out
}

fn voxel_iou(a: &HashSet<(i32, i32, i32)>, b: &HashSet<(i32, i32, i32)>) -> f64 {
    let inter = a.intersection(b).count();
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn voxel_iou_rot_max(a: &HashSet<(i32, i32, i32)>, b: &HashSet<(i32, i32, i32)>) -> f64 {
    let mut best = 0.0f64;
    for rot in 0..4 {
        let b_rot: HashSet<(i32, i32, i32)> = b
            .iter()
            .map(|&(x, y, z)| match rot {
                0 => (x, y, z),
                1 => (-z, y, x),
                2 => (-x, y, -z),
                _ => (z, y, -x),
            })
            .collect();
        best = best.max(voxel_iou(a, &b_rot));
    }
    best
}

/// Verifies anti-reskin architectural diversity across ALL pairs in each team-count group:
/// - `BaseArch3D IoU <= 0.45`
/// - `DiaArch3D IoU (max over all 4 rotations) <= 0.50`
pub fn validate_cross_world_diversity(worlds: &[BuiltArenaWorld]) -> Result<(), AnvilError> {
    let base_sets: Vec<HashSet<(i32, i32, i32)>> =
        worlds.iter().map(extract_base_arch_voxels).collect();
    let dia_sets: Vec<HashSet<(i32, i32, i32)>> =
        worlds.iter().map(extract_dia_arch_voxels).collect();

    let mut max_base_by_tc: HashMap<usize, (f64, &'static str, &'static str)> = HashMap::new();
    let mut max_dia_by_tc: HashMap<usize, (f64, &'static str, &'static str)> = HashMap::new();
    let mut violations = Vec::new();
    for i in 0..worlds.len() {
        for j in (i + 1)..worlds.len() {
            let tc = worlds[i].teams.len();
            if tc != worlds[j].teams.len() {
                continue;
            }
            let b_iou = voxel_iou(&base_sets[i], &base_sets[j]);
            let entry_b = max_base_by_tc.entry(tc).or_insert((0.0, "", ""));
            if b_iou > entry_b.0 {
                *entry_b = (b_iou, worlds[i].slug, worlds[j].slug);
            }
            if b_iou > 0.45 {
                violations.push(format!(
                    "BaseArch3D IoU {} vs {} = {:.3} (> 0.45)",
                    worlds[i].slug, worlds[j].slug, b_iou
                ));
            }
            let d_iou = voxel_iou_rot_max(&dia_sets[i], &dia_sets[j]);
            let entry_d = max_dia_by_tc.entry(tc).or_insert((0.0, "", ""));
            if d_iou > entry_d.0 {
                *entry_d = (d_iou, worlds[i].slug, worlds[j].slug);
            }
            if d_iou > 0.50 {
                violations.push(format!(
                    "DiaArch3D IoU {} vs {} = {:.3} (> 0.50)",
                    worlds[i].slug, worlds[j].slug, d_iou
                ));
            }
        }
    }
    for tc in [8usize, 4, 2] {
        if let (Some(&(b, b1, b2)), Some(&(d, d1, d2))) =
            (max_base_by_tc.get(&tc), max_dia_by_tc.get(&tc))
        {
            eprintln!(
                "Diversity [{tc}T]: max BaseArch3D IoU = {b:.3} ({b1} vs {b2}) | max DiaArch3D IoU = {d:.3} ({d1} vs {d2})"
            );
        }
    }
    if !violations.is_empty() {
        return Err(AnvilError::CorruptRegion(format!(
            "Anti-reskin IoU violations:\n    * {}",
            violations.join("\n    * ")
        )));
    }
    Ok(())
}

/// Persists a single [`BuiltArenaWorld`] to disk under `out_dir` and returns `(chunks, unique_ids)`.
pub fn save_built_world(
    built: &BuiltArenaWorld,
    out_dir: impl AsRef<Path>,
) -> Result<(usize, usize), AnvilError> {
    let out_dir = out_dir.as_ref();
    clear_region_dir(out_dir)?;
    let storage = AnvilStorage::new(out_dir);
    let world = World::new(
        format!("arena_{}", built.slug),
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Normal,
        Dimension::Overworld,
    );
    built.canvas.flush_to_world(&world);
    let saved_chunks = world.save_all_dirty()?;
    let unique_ids = built.canvas.unique_block_ids().len();
    Ok((saved_chunks, unique_ids))
}

/// Builds and persists a single original world by slug into `out_dir`.
pub fn build_original_world(
    slug: &str,
    out_dir: impl AsRef<Path>,
) -> Result<BuiltWorldReport, AnvilError> {
    let built = build_raw_world_data(slug)?;
    let (spacing, min_light, light_zero_tiles, rush_front_margin, base_arch_blocks) =
        validate_built_world(&built)?;
    let (chunk_count, unique_block_ids) = save_built_world(&built, out_dir)?;
    Ok(BuiltWorldReport {
        slug: built.slug,
        chunk_count,
        unique_block_ids,
        underside_depth: built.deck_y - built.min_island_y,
        arch_height: built.max_arena_y - built.deck_y,
        min_mid_bridge: spacing.min_mid,
        max_mid_bridge: spacing.max_mid,
        min_diamond_bridge: spacing.min_dia,
        max_diamond_bridge: spacing.max_dia,
        min_dia_mid_bridge: spacing.min_dia_mid,
        max_dia_mid_bridge: spacing.max_dia_mid,
        min_neighbor_gap: spacing.min_nb,
        max_neighbor_gap: spacing.max_nb,
        min_light,
        light_zero_tiles,
        tile_entities: built.canvas.block_entities.len(),
        base_arch_blocks,
        rush_front_margin,
        generated_configs: Vec::new(),
    })
}

/// Builds ALL 18 original `.mca` worlds under `maps_arenas_root` (`maps/arenas/<slug>`),
/// verifies every single world's P0/P1/lighting/pacing invariants AND cross-world 3D IoU diversity,
/// and writes ALL 36 arena TOML configurations under `configs_arenas_dir`.
pub fn build_all_original_arenas(
    maps_arenas_root: impl AsRef<Path>,
    configs_arenas_dir: Option<&Path>,
) -> Result<Vec<BuiltWorldReport>, AnvilError> {
    let maps_root = maps_arenas_root.as_ref();
    fs::create_dir_all(maps_root)?;
    if let Some(cfg_dir) = configs_arenas_dir {
        fs::create_dir_all(cfg_dir)?;
    }

    let mut built_worlds = Vec::with_capacity(ALL_ORIGINAL_WORLDS.len());
    let mut metrics = Vec::with_capacity(ALL_ORIGINAL_WORLDS.len());
    let mut errors: Vec<String> = Vec::new();
    for spec in ALL_ORIGINAL_WORLDS {
        let built = build_raw_world_data(spec.slug)?;
        match validate_built_world(&built) {
            Ok(m) => {
                built_worlds.push(built);
                metrics.push(m);
            }
            Err(e) => {
                errors.push(e.to_string());
                built_worlds.push(built);
            }
        }
    }
    if let Err(e) = validate_cross_world_diversity(&built_worlds) {
        errors.push(e.to_string());
    }
    if !errors.is_empty() {
        return Err(AnvilError::CorruptRegion(format!(
            "Round 2 validation failed ({} issues):\n  - {}",
            errors.len(),
            errors.join("\n  - ")
        )));
    }

    let mut reports = Vec::with_capacity(ALL_ORIGINAL_WORLDS.len());
    for ((spec, built), (spacing, min_light, light_zero_tiles, rush_front_margin, base_arch_blocks)) in
        ALL_ORIGINAL_WORLDS
            .iter()
            .zip(built_worlds.iter())
            .zip(metrics)
    {
        let out_dir = maps_root.join(spec.slug);
        let (chunk_count, unique_block_ids) = save_built_world(built, &out_dir)?;

        let mut generated_configs = Vec::with_capacity(spec.variants.len());
        if let Some(cfg_dir) = configs_arenas_dir {
            for var in spec.variants {
                let fname = format!("{}.toml", var.id);
                let toml_text = render_arena_toml(spec, var, built);
                fs::write(cfg_dir.join(&fname), toml_text)?;
                generated_configs.push(fname);
            }
        }

        reports.push(BuiltWorldReport {
            slug: spec.slug,
            chunk_count,
            unique_block_ids,
            underside_depth: built.deck_y - built.min_island_y,
            arch_height: built.max_arena_y - built.deck_y,
            min_mid_bridge: spacing.min_mid,
            max_mid_bridge: spacing.max_mid,
            min_diamond_bridge: spacing.min_dia,
            max_diamond_bridge: spacing.max_dia,
            min_dia_mid_bridge: spacing.min_dia_mid,
            max_dia_mid_bridge: spacing.max_dia_mid,
            min_neighbor_gap: spacing.min_nb,
            max_neighbor_gap: spacing.max_nb,
            min_light,
            light_zero_tiles,
            tile_entities: built.canvas.block_entities.len(),
            base_arch_blocks,
            rush_front_margin,
            generated_configs,
        });
    }
    Ok(reports)
}

/// Writes ALL 36 original arena TOML configs into `configs_arenas_dir` without rewriting `.mca` files.
pub fn write_all_original_arena_configs(
    configs_arenas_dir: impl AsRef<Path>,
) -> Result<usize, AnvilError> {
    let cfg_dir = configs_arenas_dir.as_ref();
    fs::create_dir_all(cfg_dir)?;
    let mut written = 0usize;
    for spec in ALL_ORIGINAL_WORLDS {
        let built = build_original_world_data(spec.slug)?;
        for var in spec.variants {
            let fname = format!("{}.toml", var.id);
            fs::write(cfg_dir.join(fname), render_arena_toml(spec, var, &built))?;
            written += 1;
        }
    }
    Ok(written)
}

fn fmt_f(v: f64) -> String {
    let rounded = (v * 10.0).round() / 10.0;
    let clean = if rounded == -0.0 { 0.0 } else { rounded };
    format!("{clean:.1}")
}

fn fmt_yaw(v: f32) -> String {
    let rounded = (f64::from(v) * 10.0).round() / 10.0;
    let clean = if rounded == -0.0 { 0.0 } else { rounded };
    format!("{clean:.1}")
}

/// Renders a clean declarative TOML arena configuration matching RustMC's `ArenaConfig` schema.
pub fn render_arena_toml(
    spec: &OriginalWorldSpec,
    var: &ArenaVariantSpec,
    built: &BuiltArenaWorld,
) -> String {
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "# RustMC 100% Original BedWars Arena: {} ({})",
        spec.zh_name, spec.en_name
    );
    let _ = writeln!(out, "# Theme: {}", spec.theme_summary);
    let _ = writeln!(out, "# Layout: {} | Mode: {}", spec.layout_label, var.mode);
    let _ = writeln!(out);
    let _ = writeln!(out, "id = \"{}\"", var.id);
    let _ = writeln!(out, "display_name = \"{}\"", var.display_name);
    let _ = writeln!(out, "mode = \"{}\"", var.mode);
    let _ = writeln!(out, "min_players = {}", var.min_players);
    let _ = writeln!(out, "max_players = {}", var.max_players);
    let _ = writeln!(out, "team_size = {}", var.team_size);
    let _ = writeln!(out, "world_name = \"{}\"", var.world_name);
    let _ = writeln!(out, "world_dir = \"maps/arenas/{}\"", spec.slug);
    let _ = writeln!(out, "void_y = {}", fmt_f(built.void_y));
    let _ = writeln!(out);

    let _ = writeln!(out, "[waiting_lobby]");
    let _ = writeln!(out, "x = {}", fmt_f(built.waiting_lobby.0));
    let _ = writeln!(out, "y = {}", fmt_f(built.waiting_lobby.1));
    let _ = writeln!(out, "z = {}", fmt_f(built.waiting_lobby.2));
    let _ = writeln!(out, "yaw = 0.0");
    let _ = writeln!(out, "pitch = 0.0");
    let _ = writeln!(out);

    let _ = writeln!(out, "[spectator_spawn]");
    let _ = writeln!(out, "x = {}", fmt_f(built.spectator_spawn.0));
    let _ = writeln!(out, "y = {}", fmt_f(built.spectator_spawn.1));
    let _ = writeln!(out, "z = {}", fmt_f(built.spectator_spawn.2));
    let _ = writeln!(out, "yaw = {}", fmt_yaw(built.spectator_spawn.3));
    let _ = writeln!(out, "pitch = {}", fmt_yaw(built.spectator_spawn.4));
    let _ = writeln!(out);

    let _ = writeln!(out, "[bounds_min]");
    let _ = writeln!(out, "x = {}", built.bounds_min.x);
    let _ = writeln!(out, "y = {}", built.bounds_min.y);
    let _ = writeln!(out, "z = {}", built.bounds_min.z);
    let _ = writeln!(out);

    let _ = writeln!(out, "[bounds_max]");
    let _ = writeln!(out, "x = {}", built.bounds_max.x);
    let _ = writeln!(out, "y = {}", built.bounds_max.y);
    let _ = writeln!(out, "z = {}", built.bounds_max.z);

    for t in &built.teams {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[teams]]");
        let _ = writeln!(out, "color = \"{}\"", t.color);
        let _ = writeln!(
            out,
            "spawn = {{ x = {}, y = {}, z = {}, yaw = {}, pitch = 0.0 }}",
            fmt_f(t.spawn.0),
            fmt_f(t.spawn.1),
            fmt_f(t.spawn.2),
            fmt_yaw(t.spawn.3),
        );
        let _ = writeln!(
            out,
            "bed_foot = {{ x = {}, y = {}, z = {} }}",
            t.bed_foot.x, t.bed_foot.y, t.bed_foot.z
        );
        let _ = writeln!(
            out,
            "bed_head = {{ x = {}, y = {}, z = {} }}",
            t.bed_head.x, t.bed_head.y, t.bed_head.z
        );
        let _ = writeln!(
            out,
            "forge = {{ x = {}, y = {}, z = {} }}",
            fmt_f(t.forge.0),
            fmt_f(t.forge.1),
            fmt_f(t.forge.2)
        );
        let _ = writeln!(
            out,
            "shop_npc = {{ x = {}, y = {}, z = {}, yaw = {}, pitch = 0.0 }}",
            fmt_f(t.shop_npc.0),
            fmt_f(t.shop_npc.1),
            fmt_f(t.shop_npc.2),
            fmt_yaw(t.shop_npc.3),
        );
        let _ = writeln!(
            out,
            "upgrade_npc = {{ x = {}, y = {}, z = {}, yaw = {}, pitch = 0.0 }}",
            fmt_f(t.upgrade_npc.0),
            fmt_f(t.upgrade_npc.1),
            fmt_f(t.upgrade_npc.2),
            fmt_yaw(t.upgrade_npc.3),
        );
    }

    for &(dx, dy, dz) in &built.diamond_generators {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[diamond_generators]]");
        let _ = writeln!(out, "x = {}", fmt_f(dx));
        let _ = writeln!(out, "y = {}", fmt_f(dy));
        let _ = writeln!(out, "z = {}", fmt_f(dz));
    }

    for &(ex, ey, ez) in &built.emerald_generators {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[emerald_generators]]");
        let _ = writeln!(out, "x = {}", fmt_f(ex));
        let _ = writeln!(out, "y = {}", fmt_f(ey));
        let _ = writeln!(out, "z = {}", fmt_f(ez));
    }

    out
}

fn clear_region_dir(world_dir: &Path) -> Result<(), AnvilError> {
    let region_dir = world_dir.join("region");
    if region_dir.exists() {
        for entry in fs::read_dir(&region_dir)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("mca") {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}
