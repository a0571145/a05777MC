//! Vanilla 1.8.9 crafting recipe matcher for both the 2×2 player inventory grid and the
//! 3×3 `CRAFTING_TABLE (58)` workbench grid.
//!
//! Supports both shapeless recipes and bounding-box-trimmed shaped recipes (including
//! horizontal mirror symmetry for axes, hoes, bows, fishing rods, shears, and stairs).

use a05777mc_types::{ItemStack, Slot};

/// Single ingredient matcher against a canonical 1.8.9 [`ItemStack`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Ingredient {
    /// Exact 1.8.9 item ID and exact metadata/damage value.
    Exact(i16, i16),
    /// Exact 1.8.9 item ID with any metadata/damage value (e.g. any plank `5:*`, coal/charcoal `263:*`).
    AnyMeta(i16),
}

impl Ingredient {
    #[inline]
    fn matches(self, item: &ItemStack) -> bool {
        if item.is_empty() {
            return false;
        }
        match self {
            Self::Exact(id, meta) => item.item_id == id && item.damage == meta,
            Self::AnyMeta(id) => item.item_id == id,
        }
    }
}

/// Static shaped recipe matched against the trimmed non-empty bounding box of a crafting grid.
struct ShapedRecipe {
    width: usize,
    height: usize,
    pattern: &'static [Option<Ingredient>],
    mirrored: bool,
    output_id: i16,
    output_count: i8,
    output_damage: i16,
}

const P: Option<Ingredient> = Some(Ingredient::AnyMeta(5)); // Any wooden planks
const S: Option<Ingredient> = Some(Ingredient::Exact(280, 0)); // Stick
const COBBLE: Option<Ingredient> = Some(Ingredient::Exact(4, 0));
const STONE: Option<Ingredient> = Some(Ingredient::Exact(1, 0));
const IRON: Option<Ingredient> = Some(Ingredient::Exact(265, 0));
const GOLD: Option<Ingredient> = Some(Ingredient::Exact(266, 0));
const GOLD_BLK: Option<Ingredient> = Some(Ingredient::Exact(41, 0));
const DIAMOND: Option<Ingredient> = Some(Ingredient::Exact(264, 0));
const LEATHER: Option<Ingredient> = Some(Ingredient::Exact(334, 0));
const COAL_ANY: Option<Ingredient> = Some(Ingredient::AnyMeta(263));
const COAL_EXACT: Option<Ingredient> = Some(Ingredient::Exact(263, 0));
const EMERALD: Option<Ingredient> = Some(Ingredient::Exact(388, 0));
const SAND_EXACT: Option<Ingredient> = Some(Ingredient::Exact(12, 0));
const RED_SAND: Option<Ingredient> = Some(Ingredient::Exact(12, 1));
const SAND_ANY: Option<Ingredient> = Some(Ingredient::AnyMeta(12));
const SNOWBALL: Option<Ingredient> = Some(Ingredient::Exact(332, 0));
const WHEAT: Option<Ingredient> = Some(Ingredient::Exact(296, 0));
const STRING: Option<Ingredient> = Some(Ingredient::Exact(287, 0));
const FLINT: Option<Ingredient> = Some(Ingredient::Exact(318, 0));
const FEATHER: Option<Ingredient> = Some(Ingredient::Exact(288, 0));
const APPLE: Option<Ingredient> = Some(Ingredient::Exact(260, 0));
const GUNPOWDER: Option<Ingredient> = Some(Ingredient::Exact(289, 0));
const N: Option<Ingredient> = None;

const SHAPED_RECIPES: &[ShapedRecipe] = &[
    // --- Utility / Blocks / Food ---
    // 2 vertical planks -> 4 sticks
    ShapedRecipe {
        width: 1,
        height: 2,
        pattern: &[P, P],
        mirrored: false,
        output_id: 280,
        output_count: 4,
        output_damage: 0,
    },
    // 2x2 planks -> 1 crafting table
    ShapedRecipe {
        width: 2,
        height: 2,
        pattern: &[P, P, P, P],
        mirrored: false,
        output_id: 58,
        output_count: 1,
        output_damage: 0,
    },
    // 3x3 ring of planks -> 1 chest
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[P, P, P, P, N, P, P, P, P],
        mirrored: false,
        output_id: 54,
        output_count: 1,
        output_damage: 0,
    },
    // 3x3 ring of cobblestone -> 1 furnace
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            COBBLE, COBBLE, COBBLE, COBBLE, N, COBBLE, COBBLE, COBBLE, COBBLE,
        ],
        mirrored: false,
        output_id: 61,
        output_count: 1,
        output_damage: 0,
    },
    // Coal/charcoal over stick -> 4 torches
    ShapedRecipe {
        width: 1,
        height: 2,
        pattern: &[COAL_ANY, S],
        mirrored: false,
        output_id: 50,
        output_count: 4,
        output_damage: 0,
    },
    // 3 horizontal cobblestone -> 6 cobblestone slabs (44:3)
    ShapedRecipe {
        width: 3,
        height: 1,
        pattern: &[COBBLE, COBBLE, COBBLE],
        mirrored: false,
        output_id: 44,
        output_count: 6,
        output_damage: 3,
    },
    // 3 horizontal stone -> 6 stone slabs (44:0)
    ShapedRecipe {
        width: 3,
        height: 1,
        pattern: &[STONE, STONE, STONE],
        mirrored: false,
        output_id: 44,
        output_count: 6,
        output_damage: 0,
    },
    // 2x2 sand -> 1 sandstone (24:0)
    ShapedRecipe {
        width: 2,
        height: 2,
        pattern: &[SAND_EXACT, SAND_EXACT, SAND_EXACT, SAND_EXACT],
        mirrored: false,
        output_id: 24,
        output_count: 1,
        output_damage: 0,
    },
    // 2x2 red sand -> 1 red sandstone (179:0)
    ShapedRecipe {
        width: 2,
        height: 2,
        pattern: &[RED_SAND, RED_SAND, RED_SAND, RED_SAND],
        mirrored: false,
        output_id: 179,
        output_count: 1,
        output_damage: 0,
    },
    // 2x2 snowballs -> 1 snow block (80)
    ShapedRecipe {
        width: 2,
        height: 2,
        pattern: &[SNOWBALL, SNOWBALL, SNOWBALL, SNOWBALL],
        mirrored: false,
        output_id: 80,
        output_count: 1,
        output_damage: 0,
    },
    // 3x3 wheat -> 1 hay block (170)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            WHEAT, WHEAT, WHEAT, WHEAT, WHEAT, WHEAT, WHEAT, WHEAT, WHEAT,
        ],
        mirrored: false,
        output_id: 170,
        output_count: 1,
        output_damage: 0,
    },
    // 3 horizontal wheat -> 1 bread (297)
    ShapedRecipe {
        width: 3,
        height: 1,
        pattern: &[WHEAT, WHEAT, WHEAT],
        mirrored: false,
        output_id: 297,
        output_count: 1,
        output_damage: 0,
    },
    // 3x3 storage blocks (Iron 42, Gold 41, Diamond 57, Coal 173, Emerald 133)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[IRON, IRON, IRON, IRON, IRON, IRON, IRON, IRON, IRON],
        mirrored: false,
        output_id: 42,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[GOLD, GOLD, GOLD, GOLD, GOLD, GOLD, GOLD, GOLD, GOLD],
        mirrored: false,
        output_id: 41,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND,
        ],
        mirrored: false,
        output_id: 57,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            COAL_EXACT, COAL_EXACT, COAL_EXACT, COAL_EXACT, COAL_EXACT, COAL_EXACT, COAL_EXACT,
            COAL_EXACT, COAL_EXACT,
        ],
        mirrored: false,
        output_id: 173,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            EMERALD, EMERALD, EMERALD, EMERALD, EMERALD, EMERALD, EMERALD, EMERALD, EMERALD,
        ],
        mirrored: false,
        output_id: 133,
        output_count: 1,
        output_damage: 0,
    },
    // --- Swords (Wood 268, Stone 272, Iron 267, Gold 283, Diamond 276) ---
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[P, P, S],
        mirrored: false,
        output_id: 268,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[COBBLE, COBBLE, S],
        mirrored: false,
        output_id: 272,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[IRON, IRON, S],
        mirrored: false,
        output_id: 267,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[GOLD, GOLD, S],
        mirrored: false,
        output_id: 283,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[DIAMOND, DIAMOND, S],
        mirrored: false,
        output_id: 276,
        output_count: 1,
        output_damage: 0,
    },
    // --- Pickaxes (Wood 270, Stone 274, Iron 257, Gold 285, Diamond 278) ---
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[P, P, P, N, S, N, N, S, N],
        mirrored: false,
        output_id: 270,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[COBBLE, COBBLE, COBBLE, N, S, N, N, S, N],
        mirrored: false,
        output_id: 274,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[IRON, IRON, IRON, N, S, N, N, S, N],
        mirrored: false,
        output_id: 257,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[GOLD, GOLD, GOLD, N, S, N, N, S, N],
        mirrored: false,
        output_id: 285,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[DIAMOND, DIAMOND, DIAMOND, N, S, N, N, S, N],
        mirrored: false,
        output_id: 278,
        output_count: 1,
        output_damage: 0,
    },
    // --- Axes (mirrored; Wood 271, Stone 275, Iron 258, Gold 286, Diamond 279) ---
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[P, P, P, S, N, S],
        mirrored: true,
        output_id: 271,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[COBBLE, COBBLE, COBBLE, S, N, S],
        mirrored: true,
        output_id: 275,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[IRON, IRON, IRON, S, N, S],
        mirrored: true,
        output_id: 258,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[GOLD, GOLD, GOLD, S, N, S],
        mirrored: true,
        output_id: 286,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[DIAMOND, DIAMOND, DIAMOND, S, N, S],
        mirrored: true,
        output_id: 279,
        output_count: 1,
        output_damage: 0,
    },
    // --- Shovels (Wood 269, Stone 273, Iron 256, Gold 284, Diamond 277) ---
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[P, S, S],
        mirrored: false,
        output_id: 269,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[COBBLE, S, S],
        mirrored: false,
        output_id: 273,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[IRON, S, S],
        mirrored: false,
        output_id: 256,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[GOLD, S, S],
        mirrored: false,
        output_id: 284,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[DIAMOND, S, S],
        mirrored: false,
        output_id: 277,
        output_count: 1,
        output_damage: 0,
    },
    // --- Hoes (mirrored; Wood 290, Stone 291, Iron 292, Gold 294, Diamond 293) ---
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[P, P, N, S, N, S],
        mirrored: true,
        output_id: 290,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[COBBLE, COBBLE, N, S, N, S],
        mirrored: true,
        output_id: 291,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[IRON, IRON, N, S, N, S],
        mirrored: true,
        output_id: 292,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[GOLD, GOLD, N, S, N, S],
        mirrored: true,
        output_id: 294,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 2,
        height: 3,
        pattern: &[DIAMOND, DIAMOND, N, S, N, S],
        mirrored: true,
        output_id: 293,
        output_count: 1,
        output_damage: 0,
    },
    // --- Helmets (Leather 298, Iron 306, Gold 314, Diamond 310) ---
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[LEATHER, LEATHER, LEATHER, LEATHER, N, LEATHER],
        mirrored: false,
        output_id: 298,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[IRON, IRON, IRON, IRON, N, IRON],
        mirrored: false,
        output_id: 306,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[GOLD, GOLD, GOLD, GOLD, N, GOLD],
        mirrored: false,
        output_id: 314,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[DIAMOND, DIAMOND, DIAMOND, DIAMOND, N, DIAMOND],
        mirrored: false,
        output_id: 310,
        output_count: 1,
        output_damage: 0,
    },
    // --- Chestplates (Leather 299, Iron 307, Gold 315, Diamond 311) ---
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            LEATHER, N, LEATHER, LEATHER, LEATHER, LEATHER, LEATHER, LEATHER, LEATHER,
        ],
        mirrored: false,
        output_id: 299,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[IRON, N, IRON, IRON, IRON, IRON, IRON, IRON, IRON],
        mirrored: false,
        output_id: 307,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[GOLD, N, GOLD, GOLD, GOLD, GOLD, GOLD, GOLD, GOLD],
        mirrored: false,
        output_id: 315,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            DIAMOND, N, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND, DIAMOND,
        ],
        mirrored: false,
        output_id: 311,
        output_count: 1,
        output_damage: 0,
    },
    // --- Leggings (Leather 300, Iron 308, Gold 316, Diamond 312) ---
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            LEATHER, LEATHER, LEATHER, LEATHER, N, LEATHER, LEATHER, N, LEATHER,
        ],
        mirrored: false,
        output_id: 300,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[IRON, IRON, IRON, IRON, N, IRON, IRON, N, IRON],
        mirrored: false,
        output_id: 308,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[GOLD, GOLD, GOLD, GOLD, N, GOLD, GOLD, N, GOLD],
        mirrored: false,
        output_id: 316,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            DIAMOND, DIAMOND, DIAMOND, DIAMOND, N, DIAMOND, DIAMOND, N, DIAMOND,
        ],
        mirrored: false,
        output_id: 312,
        output_count: 1,
        output_damage: 0,
    },
    // --- Boots (Leather 301, Iron 309, Gold 317, Diamond 313) ---
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[LEATHER, N, LEATHER, LEATHER, N, LEATHER],
        mirrored: false,
        output_id: 301,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[IRON, N, IRON, IRON, N, IRON],
        mirrored: false,
        output_id: 309,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[GOLD, N, GOLD, GOLD, N, GOLD],
        mirrored: false,
        output_id: 317,
        output_count: 1,
        output_damage: 0,
    },
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[DIAMOND, N, DIAMOND, DIAMOND, N, DIAMOND],
        mirrored: false,
        output_id: 313,
        output_count: 1,
        output_damage: 0,
    },
    // --- Combat / SkyWars Classics ---
    // Bow (261, mirrored)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[N, S, STRING, S, N, STRING, N, S, STRING],
        mirrored: true,
        output_id: 261,
        output_count: 1,
        output_damage: 0,
    },
    // Arrows (262, 4x)
    ShapedRecipe {
        width: 1,
        height: 3,
        pattern: &[FLINT, S, FEATHER],
        mirrored: false,
        output_id: 262,
        output_count: 4,
        output_damage: 0,
    },
    // Fishing Rod (346, mirrored)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[N, N, S, N, S, STRING, S, N, STRING],
        mirrored: true,
        output_id: 346,
        output_count: 1,
        output_damage: 0,
    },
    // Bucket (325)
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[IRON, N, IRON, N, IRON, N],
        mirrored: false,
        output_id: 325,
        output_count: 1,
        output_damage: 0,
    },
    // Shears (359, mirrored -> both diagonals)
    ShapedRecipe {
        width: 2,
        height: 2,
        pattern: &[N, IRON, IRON, N],
        mirrored: true,
        output_id: 359,
        output_count: 1,
        output_damage: 0,
    },
    // Golden Apple (322:0)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[GOLD, GOLD, GOLD, GOLD, APPLE, GOLD, GOLD, GOLD, GOLD],
        mirrored: false,
        output_id: 322,
        output_count: 1,
        output_damage: 0,
    },
    // Enchanted Golden Apple (322:1)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            GOLD_BLK, GOLD_BLK, GOLD_BLK, GOLD_BLK, APPLE, GOLD_BLK, GOLD_BLK, GOLD_BLK, GOLD_BLK,
        ],
        mirrored: false,
        output_id: 322,
        output_count: 1,
        output_damage: 1,
    },
    // TNT (46: checkerboard 5 Gunpowder + 4 Sand)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[
            GUNPOWDER, SAND_ANY, GUNPOWDER, SAND_ANY, GUNPOWDER, SAND_ANY, GUNPOWDER, SAND_ANY,
            GUNPOWDER,
        ],
        mirrored: false,
        output_id: 46,
        output_count: 1,
        output_damage: 0,
    },
    // Ladder (65, 3x: H-shape 7 sticks)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[S, N, S, S, S, S, S, N, S],
        mirrored: false,
        output_id: 65,
        output_count: 3,
        output_damage: 0,
    },
    // Oak Fence (85, 3x: 3x2 [P, S, P] / [P, S, P])
    ShapedRecipe {
        width: 3,
        height: 2,
        pattern: &[P, S, P, P, S, P],
        mirrored: false,
        output_id: 85,
        output_count: 3,
        output_damage: 0,
    },
    // Wood Stairs (53, 4x, mirrored)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[P, N, N, P, P, N, P, P, P],
        mirrored: true,
        output_id: 53,
        output_count: 4,
        output_damage: 0,
    },
    // Cobblestone Stairs (67, 4x, mirrored)
    ShapedRecipe {
        width: 3,
        height: 3,
        pattern: &[COBBLE, N, N, COBBLE, COBBLE, N, COBBLE, COBBLE, COBBLE],
        mirrored: true,
        output_id: 67,
        output_count: 4,
        output_damage: 0,
    },
];

/// Matches a 2×2 player inventory crafting grid (`slots 1..=4`, row-major) against all vanilla recipes.
pub fn match_2x2(grid: &[Slot; 4]) -> Option<ItemStack> {
    match_grid(2, 2, grid)
}

/// Matches a 3×3 crafting table grid (`slots 1..=9`, row-major) against all vanilla recipes.
pub fn match_3x3(grid: &[Slot; 9]) -> Option<ItemStack> {
    match_grid(3, 3, grid)
}

/// Consumes 1 item from every non-empty slot in `grid`, clearing slots that reach 0.
pub fn consume_grid_once(grid: &mut [Slot]) {
    for slot in grid.iter_mut() {
        if let Some(ref mut stack) = slot {
            if stack.count > 1 {
                stack.count -= 1;
            } else {
                *slot = None;
            }
        }
    }
}

/// Generic matcher for an arbitrary `width × height` row-major crafting grid.
pub fn match_grid(width: usize, height: usize, grid: &[Slot]) -> Option<ItemStack> {
    if grid.len() != width * height || width == 0 || height == 0 {
        return None;
    }

    // Collect non-empty items and compute trimmed bounding box in one pass.
    let mut non_empty: Vec<&ItemStack> = Vec::with_capacity(grid.len());
    let mut min_r = height;
    let mut max_r = 0usize;
    let mut min_c = width;
    let mut max_c = 0usize;

    for r in 0..height {
        for c in 0..width {
            if let Some(item) = grid[r * width + c].as_ref().filter(|s| !s.is_empty()) {
                non_empty.push(item);
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                min_c = min_c.min(c);
                max_c = max_c.max(c);
            }
        }
    }

    if non_empty.is_empty() {
        return None;
    }

    // 1. Shapeless recipes
    if let Some(out) = match_shapeless(&non_empty) {
        return Some(out);
    }

    let bw = max_c - min_c + 1;
    let bh = max_r - min_r + 1;

    // 2. Dynamic-meta shaped recipe: 3 horizontal Planks (5:*) -> 6x Wooden Slab (126:meta)
    if bw == 3 && bh == 1 {
        let row_base = min_r * width + min_c;
        let a = grid[row_base].as_ref().filter(|s| !s.is_empty());
        let b = grid[row_base + 1].as_ref().filter(|s| !s.is_empty());
        let c = grid[row_base + 2].as_ref().filter(|s| !s.is_empty());
        if let (Some(a), Some(b), Some(c)) = (a, b, c) {
            if a.item_id == 5 && b.item_id == 5 && c.item_id == 5 {
                let slab_meta = (a.damage & 0x07).clamp(0, 5);
                return Some(ItemStack::new(126, 6, slab_meta));
            }
        }
    }

    // 3. Static shaped recipes (with optional horizontal mirror)
    for recipe in SHAPED_RECIPES {
        if recipe.width != bw || recipe.height != bh {
            continue;
        }
        if matches_shaped_at(grid, width, min_r, min_c, recipe, false)
            || (recipe.mirrored && matches_shaped_at(grid, width, min_r, min_c, recipe, true))
        {
            return Some(ItemStack::new(
                recipe.output_id,
                recipe.output_count,
                recipe.output_damage,
            ));
        }
    }

    None
}

fn match_shapeless(items: &[&ItemStack]) -> Option<ItemStack> {
    match items.len() {
        1 => {
            let it = items[0];
            match it.item_id {
                // Oak/Spruce/Birch/Jungle Log (17:0..=3) -> 4x corresponding Planks (5:0..=3)
                17 => Some(ItemStack::new(5, 4, it.damage & 0x03)),
                // Acacia/Dark Oak Log (162:0..=1) -> 4x corresponding Planks (5:4..=5)
                162 => Some(ItemStack::new(5, 4, 4 + (it.damage & 0x01))),
                // Storage Block -> 9x Ingot/Gem
                42 if it.damage == 0 => Some(ItemStack::new(265, 9, 0)), // Iron Block -> 9 Iron Ingot
                41 if it.damage == 0 => Some(ItemStack::new(266, 9, 0)), // Gold Block -> 9 Gold Ingot
                57 if it.damage == 0 => Some(ItemStack::new(264, 9, 0)), // Diamond Block -> 9 Diamond
                173 if it.damage == 0 => Some(ItemStack::new(263, 9, 0)), // Coal Block -> 9 Coal
                133 if it.damage == 0 => Some(ItemStack::new(388, 9, 0)), // Emerald Block -> 9 Emerald
                _ => None,
            }
        }
        2 => {
            // Flint & Steel (259): shapeless Iron Ingot (265:0) + Flint (318:0)
            let a = items[0];
            let b = items[1];
            let is_iron = |s: &ItemStack| s.item_id == 265 && s.damage == 0;
            let is_flint = |s: &ItemStack| s.item_id == 318 && s.damage == 0;
            if (is_iron(a) && is_flint(b)) || (is_flint(a) && is_iron(b)) {
                return Some(ItemStack::new(259, 1, 0));
            }
            None
        }
        _ => None,
    }
}

fn matches_shaped_at(
    grid: &[Slot],
    grid_width: usize,
    min_r: usize,
    min_c: usize,
    recipe: &ShapedRecipe,
    mirror: bool,
) -> bool {
    for r in 0..recipe.height {
        for c in 0..recipe.width {
            let pat_c = if mirror { recipe.width - 1 - c } else { c };
            let expected = recipe.pattern[r * recipe.width + pat_c];
            let actual = grid[(min_r + r) * grid_width + (min_c + c)]
                .as_ref()
                .filter(|s| !s.is_empty());
            match (expected, actual) {
                (None, None) => {}
                (Some(ing), Some(item)) if ing.matches(item) => {}
                _ => return false,
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: i16) -> Slot {
        Some(ItemStack::new(id, 1, 0))
    }

    fn sm(id: i16, meta: i16) -> Slot {
        Some(ItemStack::new(id, 1, meta))
    }

    #[test]
    fn logs_to_planks_sticks_crafting_table_in_2x2_and_3x3() {
        // All 6 wood species -> matching 4x planks in 2x2
        for (log_id, log_meta, plank_meta) in [
            (17, 0, 0),
            (17, 1, 1),
            (17, 2, 2),
            (17, 3, 3),
            (162, 0, 4),
            (162, 1, 5),
        ] {
            let grid = [None, None, None, sm(log_id, log_meta)];
            assert_eq!(match_2x2(&grid), Some(ItemStack::new(5, 4, plank_meta)));
        }

        // 2 vertical planks in left or right column -> 4 sticks
        assert_eq!(
            match_2x2(&[sm(5, 0), None, sm(5, 2), None]),
            Some(ItemStack::new(280, 4, 0))
        );
        assert_eq!(
            match_2x2(&[None, sm(5, 1), None, sm(5, 5)]),
            Some(ItemStack::new(280, 4, 0))
        );

        // 2x2 planks -> crafting table (58) in both 2x2 and offset inside 3x3
        assert_eq!(
            match_2x2(&[s(5), s(5), s(5), s(5)]),
            Some(ItemStack::new(58, 1, 0))
        );
        let offset_3x3 = [
            None, None, None, None, s(5), s(5), None, s(5), s(5),
        ];
        assert_eq!(match_3x3(&offset_3x3), Some(ItemStack::new(58, 1, 0)));

        // Torches (coal + charcoal), Sandstone, Snow Block, Flint & Steel, Shears (both diagonals)
        assert_eq!(
            match_2x2(&[sm(263, 1), None, s(280), None]),
            Some(ItemStack::new(50, 4, 0))
        );
        assert_eq!(
            match_2x2(&[s(12), s(12), s(12), s(12)]),
            Some(ItemStack::new(24, 1, 0))
        );
        assert_eq!(
            match_2x2(&[s(332), s(332), s(332), s(332)]),
            Some(ItemStack::new(80, 1, 0))
        );
        assert_eq!(
            match_2x2(&[s(265), None, None, s(318)]),
            Some(ItemStack::new(259, 1, 0))
        );
        assert_eq!(
            match_2x2(&[None, s(265), s(265), None]),
            Some(ItemStack::new(359, 1, 0))
        );
        assert_eq!(
            match_2x2(&[s(265), None, None, s(265)]),
            Some(ItemStack::new(359, 1, 0))
        );
    }

    #[test]
    fn weapons_tools_armor_and_skywars_classics_3x3() {
        // Diamond Sword in left, center, or right column
        for col in 0..3 {
            let mut g: [Slot; 9] = std::array::from_fn(|_| None);
            g[col] = s(264);
            g[3 + col] = s(264);
            g[6 + col] = s(280);
            assert_eq!(match_3x3(&g), Some(ItemStack::new(276, 1, 0)));
        }

        // Diamond Axe (both left and right mirrors)
        let axe_left = [s(264), s(264), None, s(264), s(280), None, None, s(280), None];
        let axe_right = [None, s(264), s(264), None, s(280), s(264), None, s(280), None];
        assert_eq!(match_3x3(&axe_left), Some(ItemStack::new(279, 1, 0)));
        assert_eq!(match_3x3(&axe_right), Some(ItemStack::new(279, 1, 0)));

        // Iron Armor (Helmet, Chestplate, Leggings, Boots)
        let helmet = [s(265), s(265), s(265), s(265), None, s(265), None, None, None];
        let chestplate = [s(265), None, s(265), s(265), s(265), s(265), s(265), s(265), s(265)];
        let leggings = [s(265), s(265), s(265), s(265), None, s(265), s(265), None, s(265)];
        let boots = [None, None, None, s(265), None, s(265), s(265), None, s(265)];
        assert_eq!(match_3x3(&helmet), Some(ItemStack::new(306, 1, 0)));
        assert_eq!(match_3x3(&chestplate), Some(ItemStack::new(307, 1, 0)));
        assert_eq!(match_3x3(&leggings), Some(ItemStack::new(308, 1, 0)));
        assert_eq!(match_3x3(&boots), Some(ItemStack::new(309, 1, 0)));

        // Golden Apple
        let gapple = [s(266), s(266), s(266), s(266), s(260), s(266), s(266), s(266), s(266)];
        assert_eq!(match_3x3(&gapple), Some(ItemStack::new(322, 1, 0)));

        // Bow (both mirrors), Fishing Rod (both mirrors), Arrows, Bucket, TNT, Ladder, Fence, Stairs
        let bow_r = [None, s(280), s(287), s(280), None, s(287), None, s(280), s(287)];
        let bow_l = [s(287), s(280), None, s(287), None, s(280), s(287), s(280), None];
        assert_eq!(match_3x3(&bow_r), Some(ItemStack::new(261, 1, 0)));
        assert_eq!(match_3x3(&bow_l), Some(ItemStack::new(261, 1, 0)));

        let rod_r = [None, None, s(280), None, s(280), s(287), s(280), None, s(287)];
        let rod_l = [s(280), None, None, s(287), s(280), None, s(287), None, s(280)];
        assert_eq!(match_3x3(&rod_r), Some(ItemStack::new(346, 1, 0)));
        assert_eq!(match_3x3(&rod_l), Some(ItemStack::new(346, 1, 0)));

        let arrows = [None, s(318), None, None, s(280), None, None, s(288), None];
        assert_eq!(match_3x3(&arrows), Some(ItemStack::new(262, 4, 0)));

        let bucket = [s(265), None, s(265), None, s(265), None, None, None, None];
        assert_eq!(match_3x3(&bucket), Some(ItemStack::new(325, 1, 0)));

        let tnt = [s(289), s(12), s(289), s(12), s(289), s(12), s(289), s(12), s(289)];
        assert_eq!(match_3x3(&tnt), Some(ItemStack::new(46, 1, 0)));

        let ladder = [s(280), None, s(280), s(280), s(280), s(280), s(280), None, s(280)];
        assert_eq!(match_3x3(&ladder), Some(ItemStack::new(65, 3, 0)));

        let fence = [s(5), s(280), s(5), s(5), s(280), s(5), None, None, None];
        assert_eq!(match_3x3(&fence), Some(ItemStack::new(85, 3, 0)));

        let wood_stairs_l = [s(5), None, None, s(5), s(5), None, s(5), s(5), s(5)];
        let wood_stairs_r = [None, None, s(5), None, s(5), s(5), s(5), s(5), s(5)];
        assert_eq!(match_3x3(&wood_stairs_l), Some(ItemStack::new(53, 4, 0)));
        assert_eq!(match_3x3(&wood_stairs_r), Some(ItemStack::new(53, 4, 0)));

        let cobble_stairs = [None, None, s(4), None, s(4), s(4), s(4), s(4), s(4)];
        assert_eq!(match_3x3(&cobble_stairs), Some(ItemStack::new(67, 4, 0)));

        // Slabs (wooden preserves species meta, cobble 44:3, stone 44:0)
        let birch_slab = [None, None, None, sm(5, 2), sm(5, 2), sm(5, 2), None, None, None];
        assert_eq!(match_3x3(&birch_slab), Some(ItemStack::new(126, 6, 2)));
        let cobble_slab = [s(4), s(4), s(4), None, None, None, None, None, None];
        assert_eq!(match_3x3(&cobble_slab), Some(ItemStack::new(44, 6, 3)));
        let stone_slab = [s(1), s(1), s(1), None, None, None, None, None, None];
        assert_eq!(match_3x3(&stone_slab), Some(ItemStack::new(44, 6, 0)));

        // Storage block roundtrip (Iron, Gold, Diamond, Coal, Emerald)
        for (ingot, block_id) in [(265, 42), (266, 41), (264, 57), (263, 173), (388, 133)] {
            let full: [Slot; 9] = std::array::from_fn(|_| s(ingot));
            assert_eq!(match_3x3(&full), Some(ItemStack::new(block_id, 1, 0)));
            let unpack = [s(block_id), None, None, None];
            assert_eq!(match_2x2(&unpack), Some(ItemStack::new(ingot, 9, 0)));
        }

        // Chest, Bread, Hay Block
        let chest = [s(5), s(5), s(5), s(5), None, s(5), s(5), s(5), s(5)];
        assert_eq!(match_3x3(&chest), Some(ItemStack::new(54, 1, 0)));
        let bread = [s(296), s(296), s(296), None, None, None, None, None, None];
        assert_eq!(match_3x3(&bread), Some(ItemStack::new(297, 1, 0)));
        let hay: [Slot; 9] = std::array::from_fn(|_| s(296));
        assert_eq!(match_3x3(&hay), Some(ItemStack::new(170, 1, 0)));
    }
}
