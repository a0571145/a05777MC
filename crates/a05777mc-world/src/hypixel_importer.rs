//! Automated Hypixel 1.8.9 Anvil map importer, symmetry-aware geometry analyzer,
//! and bilingual BedWars arena TOML generator for all 70 downloaded maps in
//! `maps/downloaded/hypixel-bedwars-maps`.

use crate::anvil::{AnvilError, AnvilStorage};
use crate::block;
use crate::chunk::{Chunk, SECTION_SIZE};
use crate::generator::EmptyGenerator;
use crate::world::World;
use a05777mc_types::{BlockPos, BlockState, Difficulty, Dimension, Direction};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Category of an upstream Hypixel BedWars map.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum HypixelCategory {
    /// 8-team Solos & Doubles (`<slug>.toml` + `<slug>_doubles.toml`)
    SoloDoubles,
    /// 4-team 3v3v3v3 & 4v4v4v4 (`<slug>_trios.toml` + `<slug>_quads.toml`)
    TriosQuads,
    /// 2-team Dreams 4v4 / Capture (`<slug>_4v4.toml`)
    Dreams4v4,
}

impl HypixelCategory {
    pub const fn expected_teams(self) -> usize {
        match self {
            Self::SoloDoubles => 8,
            Self::TriosQuads => 4,
            Self::Dreams4v4 => 2,
        }
    }

    pub const fn expected_diamonds(self) -> usize {
        match self {
            Self::SoloDoubles | Self::TriosQuads => 4,
            Self::Dreams4v4 => 2,
        }
    }

    /// Authentic Hypixel BedWars emerald generator count:
    /// - 8-team Solos/Doubles: 4 mid emerald generators
    /// - 4-team Trios/Quads: 2 mid emerald generators
    /// - 2-team Dreams 4v4: 2 mid emerald generators
    pub const fn expected_emeralds(self) -> usize {
        match self {
            Self::SoloDoubles => 4,
            Self::TriosQuads | Self::Dreams4v4 => 2,
        }
    }
}

/// Static descriptor for a downloadable Hypixel map.
#[derive(Copy, Clone, Debug)]
pub struct HypixelMapSpec {
    pub upstream_rel_path: &'static str,
    pub slug: &'static str,
    pub en_name: &'static str,
    pub zh_name: &'static str,
    pub category: HypixelCategory,
}

impl HypixelMapSpec {
    pub fn bilingual_name(&self) -> String {
        format!("{} ({})", self.zh_name, self.en_name)
    }
}

/// Complete catalog of all 70 Hypixel BedWars maps from `Odsodium/Hypixel-Bedwars-Maps`.
pub const HYPIXEL_MAPS: &[HypixelMapSpec] = &[
    // ---- 36 Solos & Doubles Maps ----
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Acropolis", slug: "acropolis", en_name: "Acropolis", zh_name: "空岛遗迹", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Airshow", slug: "airshow", en_name: "Airshow", zh_name: "空中表演", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Amazon", slug: "amazon", en_name: "Amazon", zh_name: "亚马逊雨林", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Apollo", slug: "apollo", en_name: "Apollo", zh_name: "阿波罗神殿", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Ashfire", slug: "ashfire", en_name: "Ashfire", zh_name: "灰烬烈焰", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Bio-Hazard", slug: "bio_hazard", en_name: "Bio-Hazard", zh_name: "生化危机", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Cascade", slug: "cascade", en_name: "Cascade", zh_name: "飞流瀑布", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Cliffside", slug: "cliffside", en_name: "Cliffside", zh_name: "悬崖峭壁", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Crogorm", slug: "crogorm", en_name: "Crogorm", zh_name: "克罗戈姆", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Crypt", slug: "crypt", en_name: "Crypt", zh_name: "幽暗地窖", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Darkened", slug: "darkened", en_name: "Darkened", zh_name: "幽夜之城", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Dragonstar", slug: "dragonstar", en_name: "Dragonstar", zh_name: "龙星群岛", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Easter Basket", slug: "easter_basket", en_name: "Easter Basket", zh_name: "复活节彩篮", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Egg Hunt", slug: "egg_hunt", en_name: "Egg Hunt", zh_name: "寻蛋奇旅", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/GateWay", slug: "gateway", en_name: "GateWay", zh_name: "星际传送门", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Glacier", slug: "glacier", en_name: "Glacier", zh_name: "极地冰川", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Hollow", slug: "hollow", en_name: "Hollow", zh_name: "林间空谷", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Inca", slug: "inca", en_name: "Inca", zh_name: "印加古迹", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/LightStone", slug: "lightstone", en_name: "LightStone", zh_name: "萤石圣殿", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Lighthouse", slug: "lighthouse", en_name: "Lighthouse", zh_name: "灯塔", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/NutCracker", slug: "nutcracker", en_name: "NutCracker", zh_name: "胡桃夹子", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Orbit", slug: "orbit", en_name: "Orbit", zh_name: "星轨空间", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Orchestra", slug: "orchestra", en_name: "Orchestra", zh_name: "交响乐章", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Pernicious", slug: "pernicious", en_name: "Pernicious", zh_name: "危城遗墟", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/RoofTop", slug: "rooftop", en_name: "RoofTop", zh_name: "天台高阁", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Rooted", slug: "rooted", en_name: "Rooted", zh_name: "盘根古树", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Screamway", slug: "screamway", en_name: "Screamway", zh_name: "惊魂赛道", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Siege", slug: "siege", en_name: "Siege", zh_name: "围城堡垒", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Sky Rise", slug: "sky_rise", en_name: "Sky Rise", zh_name: "云端摩天", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Solace", slug: "solace", en_name: "Solace", zh_name: "安宁庭院", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Speedway", slug: "speedway", en_name: "Speedway", zh_name: "极速赛道", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Steampumpkin", slug: "steampumpkin", en_name: "Steampumpkin", zh_name: "蒸汽南瓜", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Toro", slug: "toro", en_name: "Toro", zh_name: "斗牛广场", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Trick or Yeet", slug: "trick_or_yeet", en_name: "Trick or Yeet", zh_name: "万圣惊魂", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Waterfall", slug: "waterfall", en_name: "Waterfall", zh_name: "碧水瀑布", category: HypixelCategory::SoloDoubles },
    HypixelMapSpec { upstream_rel_path: "solos and doubles/Zarzul", slug: "zarzul", en_name: "Zarzul", zh_name: "扎祖尔城塞", category: HypixelCategory::SoloDoubles },

    // ---- 30 4v4v4v4 & 3v3v3v3 Maps ----
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Aquarium", slug: "aquarium", en_name: "Aquarium", zh_name: "水族馆", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Ashore", slug: "ashore", en_name: "Ashore", zh_name: "海滨彼岸", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Boletum", slug: "boletum", en_name: "Boletum", zh_name: "巨菇秘境", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Carapace", slug: "carapace", en_name: "Carapace", zh_name: "甲壳堡垒", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Catalyst", slug: "catalyst", en_name: "Catalyst", zh_name: "水晶反应堆", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Cauldron", slug: "cauldron", en_name: "Cauldron", zh_name: "女巫坩埚", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Chained", slug: "chained", en_name: "Chained", zh_name: "锁链浮岛", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Dreamgrove", slug: "dreamgrove", en_name: "Dreamgrove", zh_name: "梦境树林", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Eastwood", slug: "eastwood", en_name: "Eastwood", zh_name: "东方森林", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Enchanted", slug: "enchanted", en_name: "Enchanted", zh_name: "附魔幻境", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Extinction", slug: "extinction", en_name: "Extinction", zh_name: "史前遗迹", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Fang OutPost", slug: "fang_outpost", en_name: "Fang OutPost", zh_name: "尖牙前哨", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Fort Doon", slug: "fort_doon", en_name: "Fort Doon", zh_name: "杜恩要塞", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Graveship", slug: "graveship", en_name: "Graveship", zh_name: "幽灵战船", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Hell Temple", slug: "hell_temple", en_name: "Hell Temple", zh_name: "炼狱神庙", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Holmgang", slug: "holmgang", en_name: "Holmgang", zh_name: "维京决斗场", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Horizon", slug: "horizon", en_name: "Horizon", zh_name: "天际地平线", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Katsu", slug: "katsu", en_name: "Katsu", zh_name: "和风胜地", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Lectus", slug: "lectus", en_name: "Lectus", zh_name: "罗马斗兽场", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Planet 98", slug: "planet_98", en_name: "Planet 98", zh_name: "98号行星", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Relic", slug: "relic", en_name: "Relic", zh_name: "远古遗迹", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Rise", slug: "rise", en_name: "Rise", zh_name: "晨曦高塔", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/SandCastle", slug: "sandcastle", en_name: "SandCastle", zh_name: "黄金沙堡", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Santa_s Rush", slug: "santas_rush", en_name: "Santa's Rush", zh_name: "圣诞速攻", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Sky Festival", slug: "sky_festival", en_name: "Sky Festival", zh_name: "天空庆典", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Stonekeep", slug: "stonekeep", en_name: "Stonekeep", zh_name: "磐石要塞", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Temple", slug: "temple", en_name: "Temple", zh_name: "古老神殿", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Treenan", slug: "treenan", en_name: "Treenan", zh_name: "古树之南", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Unchained", slug: "unchained", en_name: "Unchained", zh_name: "破链群岛", category: HypixelCategory::TriosQuads },
    HypixelMapSpec { upstream_rel_path: "4v4v4v4 and 3v3v3v3/Unturned", slug: "unturned", en_name: "Unturned", zh_name: "末日废墟", category: HypixelCategory::TriosQuads },

    // ---- 4 Dreams (4v4 / Capture) Maps ----
    HypixelMapSpec { upstream_rel_path: "dreams/4 v 4 maps/Cryptic", slug: "cryptic", en_name: "Cryptic", zh_name: "秘境谜窟", category: HypixelCategory::Dreams4v4 },
    HypixelMapSpec { upstream_rel_path: "dreams/4 v 4 maps/Gardens", slug: "gardens", en_name: "Gardens", zh_name: "空中花园", category: HypixelCategory::Dreams4v4 },
    HypixelMapSpec { upstream_rel_path: "dreams/4 v 4 maps/Ruins", slug: "ruins", en_name: "Ruins", zh_name: "破败废墟", category: HypixelCategory::Dreams4v4 },
    HypixelMapSpec { upstream_rel_path: "dreams/4v4 Capture/Picnic", slug: "picnic", en_name: "Picnic", zh_name: "野餐绿洲", category: HypixelCategory::Dreams4v4 },
];

/// Descriptor for the 2 Rush gameplay-mode arenas that share a verified Hypixel `.mca` map.
struct SpecialArenaSpec {
    base_slug: &'static str,
    id: &'static str,
    display_name: &'static str,
    mode: &'static str,
    min_players: usize,
    max_players: usize,
    team_size: usize,
    comment: &'static str,
}

const SPECIAL_ARENAS: &[SpecialArenaSpec] = &[
    SpecialArenaSpec {
        base_slug: "speedway",
        id: "rush_speedway",
        display_name: "极速赛道 (Rush Speedway)",
        mode: "rush",
        min_players: 2,
        max_players: 8,
        team_size: 1,
        comment: "# 特殊玩法竞技场配置：极速赛道 (复用已验证 Hypixel Speedway 地图坐标)",
    },
    SpecialArenaSpec {
        base_slug: "lighthouse",
        id: "rush_lighthouse",
        display_name: "极速灯塔 (Rush Lighthouse)",
        mode: "rush",
        min_players: 2,
        max_players: 8,
        team_size: 1,
        comment: "# 特殊玩法竞技场配置：极速灯塔 (复用已验证 Hypixel Lighthouse 地图坐标)",
    },
];

/// Summary produced after importing and verifying a single Hypixel map.
#[derive(Clone, Debug)]
pub struct ImportedMapReport {
    pub slug: String,
    pub en_name: String,
    pub zh_name: String,
    pub upstream_rel_path: String,
    pub category: HypixelCategory,
    pub chunk_count: usize,
    pub unique_block_ids: usize,
    pub team_count: usize,
    pub toml_files: Vec<String>,
}

#[derive(Clone, Copy, Debug)]
struct DetectedBed {
    foot: BlockPos,
    head: BlockPos,
}

impl DetectedBed {
    fn mid_xz(self) -> (f64, f64) {
        (
            (self.foot.x + self.head.x) as f64 * 0.5 + 0.5,
            (self.foot.z + self.head.z) as f64 * 0.5 + 0.5,
        )
    }
}

#[derive(Clone, Copy, Debug)]
struct IslandFrame {
    origin_x: f64,
    origin_z: f64,
    back_x: f64,
    back_z: f64,
    left_x: f64,
    left_z: f64,
    base_y: i32,
    chest_back: Option<f64>,
}

impl IslandFrame {
    fn fwd_x(self) -> f64 {
        -self.back_x
    }
    fn fwd_z(self) -> f64 {
        -self.back_z
    }
    fn proj_back(self, x: f64, z: f64) -> f64 {
        (x - self.origin_x) * self.back_x + (z - self.origin_z) * self.back_z
    }
    fn proj_left(self, x: f64, z: f64) -> f64 {
        (x - self.origin_x) * self.left_x + (z - self.origin_z) * self.left_z
    }
    fn to_world_xz(self, d_back: f64, d_left: f64) -> (f64, f64) {
        (
            self.origin_x + self.back_x * d_back + self.left_x * d_left,
            self.origin_z + self.back_z * d_back + self.left_z * d_left,
        )
    }
    fn spawn_yaw(self) -> f32 {
        ((-self.fwd_x()).atan2(self.fwd_z()).to_degrees()) as f32
    }
}

#[derive(Clone, Debug)]
struct AnalyzedTeam {
    color: &'static str,
    spawn: (f64, f64, f64, f32),
    bed_foot: BlockPos,
    bed_head: BlockPos,
    forge: (f64, f64, f64),
    shop_npc: (f64, f64, f64, f32),
    upgrade_npc: (f64, f64, f64, f32),
}

const TEAM_COLOR_ORDER_8: [&str; 8] = [
    "red", "blue", "green", "yellow", "aqua", "white", "pink", "gray",
];

fn parse_mca_coords(name: &str) -> Option<(i32, i32)> {
    let rest = name.strip_prefix("r.")?.strip_suffix(".mca")?;
    let (rx, rz) = rest.split_once('.')?;
    Some((rx.parse::<i32>().ok()?, rz.parse::<i32>().ok()?))
}

/// Copies only core arena region files (`r.-1.-1`..`r.0.0`, covering `[-512, +511]`) to drop
/// stray out-of-bounds WDL capture regions (e.g., NutCracker `x=-2545`, RoofTop `z=2416`).
fn copy_valid_region_files(src_world: &Path, dst_world: &Path) -> Result<(), AnvilError> {
    let src_region = src_world.join("region");
    let dst_region = dst_world.join("region");

    // Validate source directory and non-empty valid region files BEFORE wiping dst_region.
    if !src_region.is_dir() {
        return Err(AnvilError::CorruptRegion(format!(
            "missing source region directory: {src_region:?}"
        )));
    }
    if dst_region.exists() {
        if let (Ok(src_canon), Ok(dst_canon)) = (src_region.canonicalize(), dst_region.canonicalize()) {
            if src_canon == dst_canon {
                return Err(AnvilError::CorruptRegion(
                    "source and destination region directories must be distinct".to_string(),
                ));
            }
        }
    }

    let mut core_files: Vec<(PathBuf, String)> = Vec::new();
    let mut fallback_files: Vec<(PathBuf, String)> = Vec::new();
    for entry in fs::read_dir(&src_region)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let fname = entry.file_name();
        let Some(name_str) = fname.to_str() else {
            continue;
        };
        let Some((rx, rz)) = parse_mca_coords(name_str) else {
            continue;
        };
        if entry.metadata()?.len() < 8192 {
            continue;
        }
        if (-1..=0).contains(&rx) && (-1..=0).contains(&rz) {
            core_files.push((entry.path(), name_str.to_string()));
        } else {
            fallback_files.push((entry.path(), name_str.to_string()));
        }
    }

    let files_to_copy = if !core_files.is_empty() {
        core_files
    } else {
        fallback_files
    };
    if files_to_copy.is_empty() {
        return Err(AnvilError::CorruptRegion(format!(
            "no valid .mca region files found in {src_region:?}"
        )));
    }

    if dst_region.exists() {
        for entry in fs::read_dir(&dst_region)? {
            let entry = entry?;
            if entry.path().extension().and_then(|e| e.to_str()) == Some("mca") {
                fs::remove_file(entry.path())?;
            }
        }
    }
    fs::create_dir_all(&dst_region)?;

    for (src_path, name_str) in files_to_copy {
        fs::copy(src_path, dst_region.join(name_str))?;
    }
    Ok(())
}

/// Imports and analyzes ALL 70 Hypixel BedWars maps in parallel under `downloaded_root` into
/// `maps_arenas_root/<slug>/` and generates all 136 Hypixel TOMLs + 2 Rush-mode TOMLs
/// under `arenas_cfg_dir/`.
pub fn import_all_hypixel_maps(
    downloaded_root: &Path,
    maps_arenas_root: &Path,
    arenas_cfg_dir: &Path,
) -> Result<Vec<ImportedMapReport>, AnvilError> {
    fs::create_dir_all(maps_arenas_root)?;
    fs::create_dir_all(arenas_cfg_dir)?;

    let queue: Mutex<Vec<usize>> = Mutex::new((0..HYPIXEL_MAPS.len()).rev().collect());
    let results: Mutex<Vec<Option<Result<ImportedMapReport, AnvilError>>>> =
        Mutex::new((0..HYPIXEL_MAPS.len()).map(|_| None).collect());

    let threads = std::thread::available_parallelism()
        .map(|n| n.get().min(8))
        .unwrap_or(4);

    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| loop {
                let idx = {
                    let mut q = queue.lock().unwrap();
                    q.pop()
                };
                let Some(idx) = idx else { break };
                let spec = &HYPIXEL_MAPS[idx];
                let src_dir = downloaded_root.join(spec.upstream_rel_path);
                let res = if !src_dir.join("region").is_dir() {
                    Err(AnvilError::CorruptRegion(format!(
                        "missing region directory for {}: {:?}",
                        spec.en_name, src_dir
                    )))
                } else {
                    import_single_hypixel_map(spec, &src_dir, maps_arenas_root, arenas_cfg_dir)
                };
                results.lock().unwrap()[idx] = Some(res);
            });
        }
    });

    let mut reports = Vec::with_capacity(HYPIXEL_MAPS.len());
    for item in results.into_inner().unwrap() {
        reports.push(item.expect("all map slots populated")?);
    }
    Ok(reports)
}

/// Imports, analyzes, enriches, and generates TOML config(s) for a single Hypixel map.
pub fn import_single_hypixel_map(
    spec: &HypixelMapSpec,
    src_dir: &Path,
    maps_arenas_root: &Path,
    arenas_cfg_dir: &Path,
) -> Result<ImportedMapReport, AnvilError> {
    let out_world_dir = maps_arenas_root.join(spec.slug);
    copy_valid_region_files(src_dir, &out_world_dir)?;

    let storage = AnvilStorage::new(&out_world_dir);
    let world = World::new(
        format!("arena_{}", spec.slug),
        Arc::new(EmptyGenerator::new()),
        Some(storage),
        Difficulty::Normal,
        Dimension::Overworld,
    );
    world.prewarm_existing_chunks()?;

    let scan = scan_world_geometry(&world);

    let expected_teams = spec.category.expected_teams();
    let team_beds = select_team_beds(&scan.beds, expected_teams);
    if team_beds.len() < expected_teams {
        return Err(AnvilError::CorruptRegion(format!(
            "map {} only detected {} beds (expected {expected_teams})",
            spec.en_name,
            team_beds.len()
        )));
    }

    let (map_cx, map_cz) = compute_center(&team_beds);
    let min_bed_y = team_beds.iter().map(|b| b.foot.y).min().unwrap_or(65);
    let max_bed_y = team_beds.iter().map(|b| b.foot.y).max().unwrap_or(65);
    let avg_bed_y =
        (team_beds.iter().map(|b| b.foot.y).sum::<i32>() as f64 / team_beds.len() as f64).round()
            as i32;
    let max_bed_radius = team_beds
        .iter()
        .map(|b| ((b.foot.x - map_cx) as f64).hypot((b.foot.z - map_cz) as f64))
        .fold(40.0f64, f64::max);
    let avg_bed_radius = team_beds
        .iter()
        .map(|b| ((b.foot.x - map_cx) as f64).hypot((b.foot.z - map_cz) as f64))
        .sum::<f64>()
        / team_beds.len() as f64;
    let arena_radius = (max_bed_radius + 75.0).max(140.0);

    // 1. Detect Hypixel's built-in Waiting Lobby (265 stained-glass floor box) OR build a clean one.
    let mut dirty = false;
    let (wl_floor_y, waiting_lobby) = if let Some((wy, wx, wz)) =
        detect_existing_waiting_lobby(&world, map_cx, map_cz, max_bed_y)
    {
        (wy, (wx, (wy + 1) as f64, wz))
    } else {
        let play_max_y = compute_playfield_bounds(&world, map_cx, map_cz, arena_radius, 255).3;
        let wy = (play_max_y + 15).clamp(115, 235);
        build_waiting_lobby(&world, map_cx, wy, map_cz, 8, 9);
        world.recalculate_all_lighting();
        dirty = true;
        (wy, (map_cx as f64 + 0.5, (wy + 1) as f64, map_cz as f64 + 0.5))
    };

    // 2. Compute clean playfield bounding box (strictly below waiting lobby & inside arena_radius).
    let (min_x, max_x, min_y, _max_y, min_z, max_z) =
        compute_playfield_bounds(&world, map_cx, map_cz, arena_radius, wl_floor_y - 2);

    // 3. Optimal background-subtracted team color classification.
    let assigned_colors = assign_team_colors(&world, &team_beds, spec.category);

    // 4. Analyze ALL team islands using chest/echest/barrier/forge-pit cues + symmetry consensus.
    let (teams, teams_dirty) = analyze_all_teams(
        &world,
        &team_beds,
        &assigned_colors,
        &scan.chests,
        &scan.echests,
        &scan.barriers,
        map_cx,
        map_cz,
    );
    dirty |= teams_dirty;

    // 5. Exact Diamond Generators (supports cardinal, diagonal, offset, and linear layouts).
    let dia_in_arena: Vec<BlockPos> = scan
        .dia_blocks
        .iter()
        .copied()
        .filter(|p| {
            let d = ((p.x - map_cx) as f64).hypot((p.z - map_cz) as f64);
            d <= arena_radius && p.y < wl_floor_y - 3
        })
        .collect();
    let (diamond_gens, dia_dirty) = resolve_diamond_generators(
        &world,
        &dia_in_arena,
        &team_beds,
        map_cx,
        map_cz,
        avg_bed_y,
        avg_bed_radius,
        wl_floor_y,
        spec.category.expected_diamonds(),
    );
    dirty |= dia_dirty;

    // 6. Exact Emerald Generators (authentic Hypixel count: 4 for Solo/Doubles, 2 for Trios/Quads & 4v4).
    let em_in_arena: Vec<BlockPos> = scan
        .em_blocks
        .iter()
        .copied()
        .filter(|p| {
            let d = ((p.x - map_cx) as f64).hypot((p.z - map_cz) as f64);
            d <= arena_radius && p.y < wl_floor_y - 3
        })
        .collect();
    let (emerald_gens, em_dirty) = resolve_emerald_generators(
        &world,
        spec.slug,
        &em_in_arena,
        &team_beds,
        map_cx,
        map_cz,
        avg_bed_y,
        wl_floor_y,
        spec.category.expected_emeralds(),
    );
    dirty |= em_dirty;

    if dirty {
        world.save_all_dirty()?;
    }

    let (final_chunks, final_ids) = crate::map_builder::inspect_world_stats(&out_world_dir)?;

    let lowest_feature_y = teams
        .iter()
        .map(|t| (t.spawn.1 as i32).min(t.bed_foot.y))
        .chain(diamond_gens.iter().map(|g| g.1 as i32))
        .chain(emerald_gens.iter().map(|g| g.1 as i32))
        .min()
        .unwrap_or(min_bed_y);
    let void_y = (lowest_feature_y - 24)
        .min(min_y - 5)
        .clamp(5, (lowest_feature_y - 12).max(5)) as f64;
    let bounds_min = BlockPos::new(
        min_x - 20,
        (min_y - 16).max(0).min(void_y.floor() as i32),
        min_z - 20,
    );
    let bounds_max = BlockPos::new(max_x + 20, (wl_floor_y - 3).min(255), max_z + 20);
    let spectator_spawn = (
        map_cx as f64 + 0.5,
        (wl_floor_y - 6).max(avg_bed_y + 18) as f64,
        map_cz as f64 + 0.5,
    );

    let mut toml_files = Vec::new();
    match spec.category {
        HypixelCategory::SoloDoubles => {
            let solo_fname = format!("{}.toml", spec.slug);
            let solo_path = arenas_cfg_dir.join(&solo_fname);
            let solo_world_name = format!("arena_{}", spec.slug);
            let solo_toml = render_arena_toml(
                "# 自动导入并验证的 Hypixel 起床战争地图配置",
                spec.slug,
                &spec.bilingual_name(),
                "solo",
                2,
                8,
                1,
                &solo_world_name,
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(&solo_path, solo_toml)?;
            toml_files.push(solo_fname);

            let dbl_id = format!("{}_doubles", spec.slug);
            let dbl_fname = format!("{dbl_id}.toml");
            let dbl_path = arenas_cfg_dir.join(&dbl_fname);
            let dbl_toml = render_arena_toml(
                "# 自动导入并验证的 Hypixel 起床战争地图配置",
                &dbl_id,
                &format!("{} · 双人 ({} Doubles)", spec.zh_name, spec.en_name),
                "doubles",
                4,
                16,
                2,
                &format!("arena_{}_doubles", spec.slug),
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(&dbl_path, dbl_toml)?;
            toml_files.push(dbl_fname);
        }
        HypixelCategory::TriosQuads => {
            let trios_id = format!("{}_trios", spec.slug);
            let trios_fname = format!("{trios_id}.toml");
            let trios_toml = render_arena_toml(
                "# 自动导入并验证的 Hypixel 起床战争地图配置",
                &trios_id,
                &format!("{} · 三人 ({} Trios)", spec.zh_name, spec.en_name),
                "trios",
                6,
                12,
                3,
                &format!("arena_{}_trios", spec.slug),
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(arenas_cfg_dir.join(&trios_fname), trios_toml)?;
            toml_files.push(trios_fname);

            let quads_id = format!("{}_quads", spec.slug);
            let quads_fname = format!("{quads_id}.toml");
            let quads_toml = render_arena_toml(
                "# 自动导入并验证的 Hypixel 起床战争地图配置",
                &quads_id,
                &format!("{} ({})", spec.zh_name, spec.en_name),
                "quads",
                4,
                16,
                4,
                &format!("arena_{}", spec.slug),
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(arenas_cfg_dir.join(&quads_fname), quads_toml)?;
            toml_files.push(quads_fname);
        }
        HypixelCategory::Dreams4v4 => {
            let id = format!("{}_4v4", spec.slug);
            let fname = format!("{id}.toml");
            let toml = render_arena_toml(
                "# 自动导入并验证的 Hypixel 起床战争地图配置",
                &id,
                &format!("{} · 4v4 ({} 4v4)", spec.zh_name, spec.en_name),
                "4v4",
                2,
                8,
                4,
                &format!("arena_{}", spec.slug),
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(arenas_cfg_dir.join(&fname), toml)?;
            toml_files.push(fname);
        }
    }

    // Regenerate any special-mode arenas that share this base Hypixel map
    for sp in SPECIAL_ARENAS {
        if sp.base_slug == spec.slug {
            let fname = format!("{}.toml", sp.id);
            let sp_toml = render_arena_toml(
                sp.comment,
                sp.id,
                sp.display_name,
                sp.mode,
                sp.min_players,
                sp.max_players,
                sp.team_size,
                &format!("arena_{}", sp.id),
                &format!("maps/arenas/{}", spec.slug),
                void_y,
                waiting_lobby,
                spectator_spawn,
                bounds_min,
                bounds_max,
                &teams,
                &diamond_gens,
                &emerald_gens,
            );
            fs::write(arenas_cfg_dir.join(&fname), sp_toml)?;
            toml_files.push(fname);
        }
    }

    Ok(ImportedMapReport {
        slug: spec.slug.to_string(),
        en_name: spec.en_name.to_string(),
        zh_name: spec.zh_name.to_string(),
        upstream_rel_path: spec.upstream_rel_path.to_string(),
        category: spec.category,
        chunk_count: final_chunks,
        unique_block_ids: final_ids.len(),
        team_count: teams.len(),
        toml_files,
    })
}

struct WorldScan {
    beds: Vec<DetectedBed>,
    chests: Vec<BlockPos>,
    echests: Vec<BlockPos>,
    barriers: Vec<BlockPos>,
    dia_blocks: Vec<BlockPos>,
    em_blocks: Vec<BlockPos>,
}

fn scan_world_geometry(world: &World) -> WorldScan {
    let mut bed_feet = Vec::new();
    let mut chests = Vec::new();
    let mut echests = Vec::new();
    let mut barriers = Vec::new();
    let mut dia_blocks = Vec::new();
    let mut em_blocks = Vec::new();

    world.visit_non_air_blocks(|pos, state| {
        // Ignore far-away stray capture chunks outside [-300, 300]
        if pos.x.abs() > 300 || pos.z.abs() > 300 {
            return;
        }
        let id = state.block_id();
        match id {
            block::BED if (state.metadata() & 0x08) == 0 => {
                bed_feet.push((pos, state.metadata()));
            }
            block::CHEST => chests.push(pos),
            block::ENDER_CHEST => echests.push(pos),
            block::BARRIER => barriers.push(pos),
            block::DIAMOND_BLOCK => dia_blocks.push(pos),
            block::EMERALD_BLOCK => em_blocks.push(pos),
            _ => {}
        }
    });

    bed_feet.sort_by_key(|(p, _)| (p.y, p.x, p.z));
    chests.sort_by_key(|p| (p.y, p.x, p.z));
    echests.sort_by_key(|p| (p.y, p.x, p.z));
    barriers.sort_by_key(|p| (p.y, p.x, p.z));
    dia_blocks.sort_by_key(|p| (p.y, p.x, p.z));
    em_blocks.sort_by_key(|p| (p.y, p.x, p.z));

    let mut beds = Vec::new();
    for (foot, meta) in bed_feet {
        let primary = match meta & 0x03 {
            0 => Direction::South,
            1 => Direction::West,
            2 => Direction::North,
            _ => Direction::East,
        };
        let dirs = [
            primary,
            Direction::North,
            Direction::South,
            Direction::East,
            Direction::West,
        ];
        for d in dirs {
            let candidate = foot.offset(d);
            let s = world.get_block(candidate);
            if s.block_id() == block::BED && (s.metadata() & 0x08) != 0 {
                beds.push(DetectedBed { foot, head: candidate });
                break;
            }
        }
    }

    WorldScan {
        beds,
        chests,
        echests,
        barriers,
        dia_blocks,
        em_blocks,
    }
}

fn select_team_beds(beds: &[DetectedBed], expected: usize) -> Vec<DetectedBed> {
    let mut dedup: Vec<DetectedBed> = Vec::new();
    for &b in beds {
        let too_close = dedup.iter().any(|existing| {
            let dx = existing.foot.x - b.foot.x;
            let dz = existing.foot.z - b.foot.z;
            let dy = existing.foot.y - b.foot.y;
            dx * dx + dz * dz < 144 && dy.abs() <= 8
        });
        if !too_close {
            dedup.push(b);
        }
    }

    if dedup.len() <= expected {
        return dedup;
    }

    // Use robust median center, elevation, and ring radius so neither interior decorative beds
    // nor distant/elevated outlier beds can evict real team beds.
    let mut xs: Vec<f64> = dedup.iter().map(|b| b.foot.x as f64).collect();
    let mut zs: Vec<f64> = dedup.iter().map(|b| b.foot.z as f64).collect();
    let mut ys: Vec<f64> = dedup.iter().map(|b| b.foot.y as f64).collect();
    let med_x = median_f64(&mut xs);
    let med_z = median_f64(&mut zs);
    let med_y = median_f64(&mut ys);

    let mut radii: Vec<f64> = dedup
        .iter()
        .map(|b| (b.foot.x as f64 - med_x).hypot(b.foot.z as f64 - med_z))
        .collect();
    let med_r = median_f64(&mut radii);

    let mut scored: Vec<(f64, DetectedBed)> = dedup
        .into_iter()
        .map(|b| {
            let r = (b.foot.x as f64 - med_x).hypot(b.foot.z as f64 - med_z);
            let r_dev = (r - med_r).abs();
            let y_dev = (b.foot.y as f64 - med_y).abs();
            (r_dev + y_dev * 2.5, b)
        })
        .collect();
    scored.sort_by(|a, b| a.0.total_cmp(&b.0));
    scored.truncate(expected);
    scored.into_iter().map(|(_, b)| b).collect()
}

fn compute_center(beds: &[DetectedBed]) -> (i32, i32) {
    if beds.is_empty() {
        return (0, 0);
    }
    let sx: f64 = beds.iter().map(|b| b.foot.x as f64).sum();
    let sz: f64 = beds.iter().map(|b| b.foot.z as f64).sum();
    let n = beds.len() as f64;
    ((sx / n).round() as i32, (sz / n).round() as i32)
}

/// Detects Hypixel's built-in 23×23 wood+stained-glass sky waiting lobby (`>= 100` glass blocks on a single Y).
fn detect_existing_waiting_lobby(
    world: &World,
    map_cx: i32,
    map_cz: i32,
    max_bed_y: i32,
) -> Option<(i32, f64, f64)> {
    let mut by_y: HashMap<i32, Vec<(i32, i32)>> = HashMap::new();
    for x in (map_cx - 24)..=(map_cx + 24) {
        for z in (map_cz - 24)..=(map_cz + 24) {
            for y in (max_bed_y + 18).max(85)..=245 {
                let id = world.get_block(BlockPos::new(x, y, z)).block_id();
                if id == block::STAINED_GLASS || id == block::GLASS {
                    by_y.entry(y).or_default().push((x, z));
                }
            }
        }
    }

    // Choose the highest horizontal glass floor with >= 100 glass blocks (Hypixel standard has 265).
    let (wl_y, pts) = by_y
        .into_iter()
        .filter(|(_, pts)| pts.len() >= 100)
        .max_by_key(|(y, pts)| (pts.len() >= 200, *y))?;

    let cx = (pts.iter().map(|p| p.0 as f64).sum::<f64>() / pts.len() as f64).round() as i32;
    let cz = (pts.iter().map(|p| p.1 as f64).sum::<f64>() / pts.len() as f64).round() as i32;

    // Find closest standable open spot at y = wl_y + 1 near (cx, cz)
    let mut best: Option<(i32, BlockPos)> = None;
    for dx in -6..=6 {
        for dz in -6..=6 {
            let stand = BlockPos::new(cx + dx, wl_y + 1, cz + dz);
            if !is_good_standable(world, stand) {
                continue;
            }
            let open = count_open_neighbors(world, stand);
            let score = open * 20 - (dx * dx + dz * dz) * 3;
            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, stand));
            }
        }
    }

    best.map(|(_, p)| (wl_y, p.x as f64 + 0.5, p.z as f64 + 0.5))
}

fn compute_playfield_bounds(
    world: &World,
    map_cx: i32,
    map_cz: i32,
    arena_radius: f64,
    max_allowed_y: i32,
) -> (i32, i32, i32, i32, i32, i32) {
    let mut min_x = i32::MAX;
    let mut max_x = i32::MIN;
    let mut min_y = i32::MAX;
    let mut max_y = i32::MIN;
    let mut min_z = i32::MAX;
    let mut max_z = i32::MIN;

    let r_i = arena_radius.ceil() as i32;
    world.visit_non_air_blocks(|pos, state| {
        if state.block_id() == block::BARRIER {
            return;
        }
        if (pos.x - map_cx).abs() > r_i || (pos.z - map_cz).abs() > r_i || pos.y > max_allowed_y {
            return;
        }
        min_x = min_x.min(pos.x);
        max_x = max_x.max(pos.x);
        min_y = min_y.min(pos.y);
        max_y = max_y.max(pos.y);
        min_z = min_z.min(pos.z);
        max_z = max_z.max(pos.z);
    });

    if min_x > max_x {
        (-100, 100, 40, 100, -100, 100)
    } else {
        (min_x, max_x, min_y, max_y, min_z, max_z)
    }
}

/// Optimal background-subtracted team color assignment using exact max-weight bipartite matching.
fn assign_team_colors(
    world: &World,
    beds: &[DetectedBed],
    category: HypixelCategory,
) -> Vec<&'static str> {
    let palette: &[&str] = match category {
        HypixelCategory::SoloDoubles => &TEAM_COLOR_ORDER_8,
        HypixelCategory::TriosQuads => &TEAM_COLOR_ORDER_8[..4],
        HypixelCategory::Dreams4v4 => &TEAM_COLOR_ORDER_8[..2],
    };

    let n = beds.len();
    let m = palette.len();
    let mut scores = vec![vec![0i64; m]; n];
    for (bi, bed) in beds.iter().enumerate() {
        for dx in -18..=18 {
            for dy in -6..=10 {
                for dz in -18..=18 {
                    let pos = BlockPos::new(bed.foot.x + dx, bed.foot.y + dy, bed.foot.z + dz);
                    let st = world.get_block(pos);
                    let weight = match st.block_id() {
                        block::WOOL => 10,
                        block::CARPET => 5,
                        block::STAINED_GLASS => 4,
                        block::STAINED_GLASS_PANE => 3,
                        block::STAINED_HARDENED_CLAY => 2,
                        _ => continue,
                    };
                    let meta = st.metadata();
                    for (ci, &cname) in palette.iter().enumerate() {
                        if matches_team_color_meta(cname, meta) {
                            scores[bi][ci] += weight;
                        }
                    }
                }
            }
        }
    }

    // Subtract per-color minimum across all islands so shared map-theme blocks (e.g. white snow
    // or gray stone/clay) cancel out completely.
    for ci in 0..m {
        let min_col = (0..n).map(|bi| scores[bi][ci]).min().unwrap_or(0);
        for row in &mut scores {
            row[ci] -= min_col;
        }
    }

    // Exact maximum-weight bipartite matching via backtracking (n <= 8, max 40,320 perms -> <0.2ms).
    let mut best_score = i64::MIN;
    let mut best_assign = vec![0usize; n];
    let mut cur_assign = vec![0usize; n];
    let mut used = vec![false; m];

    // Precompute upper bound per remaining row for fast branch-and-bound pruning.
    let row_max: Vec<i64> = scores
        .iter()
        .map(|r| r.iter().copied().max().unwrap_or(0))
        .collect();
    let mut suffix_max = vec![0i64; n + 1];
    for i in (0..n).rev() {
        suffix_max[i] = suffix_max[i + 1] + row_max[i];
    }

    #[allow(clippy::too_many_arguments)]
    fn dfs(
        bi: usize,
        acc: i64,
        scores: &[Vec<i64>],
        suffix_max: &[i64],
        used: &mut [bool],
        cur: &mut [usize],
        best_score: &mut i64,
        best_assign: &mut [usize],
    ) {
        if bi == scores.len() {
            if acc > *best_score {
                *best_score = acc;
                best_assign.copy_from_slice(cur);
            }
            return;
        }
        if acc + suffix_max[bi] <= *best_score {
            return;
        }
        for ci in 0..used.len() {
            if !used[ci] {
                used[ci] = true;
                cur[bi] = ci;
                dfs(
                    bi + 1,
                    acc + scores[bi][ci],
                    scores,
                    suffix_max,
                    used,
                    cur,
                    best_score,
                    best_assign,
                );
                used[ci] = false;
            }
        }
    }

    dfs(
        0,
        0,
        &scores,
        &suffix_max,
        &mut used,
        &mut cur_assign,
        &mut best_score,
        &mut best_assign,
    );

    best_assign.into_iter().map(|ci| palette[ci]).collect()
}

fn matches_team_color_meta(color: &str, meta: u8) -> bool {
    match color {
        "red" => meta == 14,
        "blue" => meta == 11,
        "green" => meta == 5 || meta == 13,
        "yellow" => meta == 4,
        "aqua" => meta == 3 || meta == 9,
        "white" => meta == 0,
        "pink" => meta == 6 || meta == 2,
        "gray" => meta == 7 || meta == 8,
        _ => false,
    }
}

fn is_bad_floor_block(id: u16) -> bool {
    matches!(
        id,
        block::AIR
            | block::BED
            | block::BARRIER
            | block::CHEST
            | block::TRAPPED_CHEST
            | block::ENDER_CHEST
            | block::FENCE
            | block::FENCE_GATE
            | block::COBBLESTONE_WALL
            | block::IRON_BARS
            | block::GLASS_PANE
            | block::STAINED_GLASS_PANE
            | block::CARPET
            | block::LEAVES
            | block::LEAVES2
            | block::TRAPDOOR
            | block::IRON_TRAPDOOR
            | block::WOODEN_DOOR
            | block::IRON_DOOR
            | block::LADDER
            | block::CAKE
    )
}

fn is_slab_block(id: u16) -> bool {
    matches!(id, block::STONE_SLAB | block::WOODEN_SLAB | 182)
}

fn is_stairs_block(id: u16) -> bool {
    matches!(
        id,
        block::OAK_STAIRS
            | block::STONE_STAIRS
            | block::BRICK_STAIRS
            | block::STONE_BRICK_STAIRS
            | block::NETHER_BRICK_STAIRS
            | block::SANDSTONE_STAIRS
            | block::SPRUCE_STAIRS
            | block::BIRCH_STAIRS
            | block::JUNGLE_STAIRS
            | block::QUARTZ_STAIRS
            | 163
            | 164
            | 180
    )
}

fn is_forge_material(id: u16) -> bool {
    is_slab_block(id)
        || matches!(
            id,
            block::IRON_BLOCK
                | block::GOLD_BLOCK
                | block::FURNACE
                | block::LIT_FURNACE
                | block::ANVIL
                | block::CAULDRON
                | block::HOPPER
        )
}

fn is_standable_pos(world: &World, pos: BlockPos) -> bool {
    let below = world.get_block(BlockPos::new(pos.x, pos.y - 1, pos.z));
    let feet = world.get_block(pos);
    let head = world.get_block(BlockPos::new(pos.x, pos.y + 1, pos.z));
    block::is_solid(below.block_id())
        && !block::is_bed(below.block_id())
        && below.block_id() != block::BARRIER
        && feet.is_air()
        && head.is_air()
}

fn is_good_standable(world: &World, pos: BlockPos) -> bool {
    let below = world.get_block(BlockPos::new(pos.x, pos.y - 1, pos.z));
    let feet = world.get_block(pos);
    let head = world.get_block(BlockPos::new(pos.x, pos.y + 1, pos.z));
    block::is_solid(below.block_id())
        && !is_bad_floor_block(below.block_id())
        && feet.is_air()
        && head.is_air()
}

fn is_walkable_feet_space(id: u16) -> bool {
    id == block::AIR || id == block::CARPET
}

fn count_open_neighbors(world: &World, pos: BlockPos) -> i32 {
    let mut n = 0;
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        let nb = BlockPos::new(pos.x + dx, pos.y, pos.z + dz);
        let below = world.get_block(BlockPos::new(nb.x, nb.y - 1, nb.z)).block_id();
        let feet = world.get_block(nb).block_id();
        let head = world.get_block(BlockPos::new(nb.x, nb.y + 1, nb.z)).block_id();
        if block::is_solid(below)
            && !block::is_bed(below)
            && below != block::BARRIER
            && is_walkable_feet_space(feet)
            && head == block::AIR
        {
            n += 1;
        }
    }
    n
}

fn snap_or_normalize(vx: f64, vz: f64) -> (f64, f64) {
    let len = vx.hypot(vz);
    if len < 1e-6 {
        return (0.0, 1.0);
    }
    let ax = vx.abs();
    let az = vz.abs();
    if ax >= az * 2.1 {
        (vx.signum(), 0.0)
    } else if az >= ax * 2.1 {
        (0.0, vz.signum())
    } else {
        (vx / len, vz / len)
    }
}

fn build_island_frame(
    world: &World,
    bed: DetectedBed,
    chests: &[BlockPos],
    echests: &[BlockPos],
    map_cx: i32,
    map_cz: i32,
) -> IslandFrame {
    let (bed_mx, bed_mz) = bed.mid_xz();
    let nearest_chest = chests
        .iter()
        .copied()
        .filter(|p| {
            let d = ((p.x as f64 + 0.5) - bed_mx).hypot((p.z as f64 + 0.5) - bed_mz);
            d <= 28.0 && (p.y - bed.foot.y).abs() <= 8
        })
        .min_by(|a, b| {
            let da = ((a.x as f64 + 0.5) - bed_mx).hypot((a.z as f64 + 0.5) - bed_mz);
            let db = ((b.x as f64 + 0.5) - bed_mx).hypot((b.z as f64 + 0.5) - bed_mz);
            da.total_cmp(&db)
        });

    let nearest_echest = echests
        .iter()
        .copied()
        .filter(|p| {
            let d = ((p.x as f64 + 0.5) - bed_mx).hypot((p.z as f64 + 0.5) - bed_mz);
            d <= 28.0 && (p.y - bed.foot.y).abs() <= 8
        })
        .min_by(|a, b| {
            let da = ((a.x as f64 + 0.5) - bed_mx).hypot((a.z as f64 + 0.5) - bed_mz);
            let db = ((b.x as f64 + 0.5) - bed_mx).hypot((b.z as f64 + 0.5) - bed_mz);
            da.total_cmp(&db)
        });

    let (origin_x, origin_z, back_x, back_z, base_y, chest_back) = match (nearest_chest, nearest_echest) {
        (Some(c), Some(e)) => {
            let mx = (c.x + e.x) as f64 * 0.5 + 0.5;
            let mz = (c.z + e.z) as f64 * 0.5 + 0.5;
            let vx = (c.x - e.x) as f64;
            let vz = (c.z - e.z) as f64;
            let dx = mx - bed_mx;
            let dz = mz - bed_mz;
            let vlen = vx.hypot(vz);
            let dlen = dx.hypot(dz);
            let cos_a = if vlen > 0.1 && dlen > 0.1 {
                (vx * dx + vz * dz).abs() / (vlen * dlen)
            } else {
                0.0
            };

            if cos_a < 0.55 && vlen >= 2.0 {
                // Standard & laterally-offset bases (67/68 maps, incl. Egg Hunt & Ruins):
                // Chest & EChest sit on opposite walls, so room axis is perpendicular to (C - E)
                // and room lateral centerline passes through their midpoint M!
                let (mut rx, mut rz) = (-vz, vx);
                if rx * dx + rz * dz < 0.0 {
                    rx = -rx;
                    rz = -rz;
                }
                let (bx, bz) = snap_or_normalize(rx, rz);
                let lx = -bz;
                let lz = bx;
                let lat_shift = dx * lx + dz * lz;
                let ox = bed_mx + lx * lat_shift;
                let oz = bed_mz + lz * lat_shift;
                let cb = (mx - ox) * bx + (mz - oz) * bz;
                (ox, oz, bx, bz, c.y.min(e.y), Some(cb))
            } else if cos_a >= 0.55 && vlen >= 2.0 {
                // Same-wall Chest & EChest (e.g. Cliffside): room axis is parallel to (C - E),
                // oriented away from bed, with lateral center at the bed!
                let (mut rx, mut rz) = (vx, vz);
                if rx * dx + rz * dz < 0.0 {
                    rx = -rx;
                    rz = -rz;
                }
                let (bx, bz) = snap_or_normalize(rx, rz);
                let cb = dx * bx + dz * bz;
                (bed_mx, bed_mz, bx, bz, bed.foot.y, Some(cb))
            } else {
                let (bx, bz) = snap_or_normalize(dx, dz);
                let cb = dx * bx + dz * bz;
                (bed_mx, bed_mz, bx, bz, c.y.min(e.y), Some(cb))
            }
        }
        (Some(p), None) | (None, Some(p)) => {
            let by = p.y;
            let vx = (p.x as f64 + 0.5) - bed_mx;
            let vz = (p.z as f64 + 0.5) - bed_mz;
            let mut sx = 0.0;
            let mut sz = 0.0;
            let mut sc = 0usize;
            for dx in -24..=24 {
                for dz in -24..=24 {
                    if dx * dx + dz * dz > 24 * 24 {
                        continue;
                    }
                    let floor_p = BlockPos::new(bed.foot.x + dx, by - 1, bed.foot.z + dz);
                    let stand_p = BlockPos::new(bed.foot.x + dx, by, bed.foot.z + dz);
                    if is_slab_block(world.get_block(floor_p).block_id())
                        && is_standable_pos(world, stand_p)
                    {
                        let px = stand_p.x as f64 + 0.5 - bed_mx;
                        let pz = stand_p.z as f64 + 0.5 - bed_mz;
                        if px * vx + pz * vz > 0.0 && px.hypot(pz) >= 8.0 {
                            sx += px;
                            sz += pz;
                            sc += 1;
                        }
                    }
                }
            }
            let (bx, bz) = if sc >= 4 {
                snap_or_normalize(sx / sc as f64, sz / sc as f64)
            } else {
                snap_or_normalize(vx, vz)
            };
            let cb = vx * bx + vz * bz;
            (bed_mx, bed_mz, bx, bz, by, Some(cb))
        }
        (None, None) => {
            let (bx, bz) =
                snap_or_normalize(bed_mx - (map_cx as f64 + 0.5), bed_mz - (map_cz as f64 + 0.5));
            (bed_mx, bed_mz, bx, bz, bed.foot.y, None)
        }
    };

    // fwd = (-back_x, -back_z). When facing fwd, player's LEFT is (fwd_z, -fwd_x) = (-back_z, back_x).
    let left_x = -back_z;
    let left_z = back_x;

    IslandFrame {
        origin_x,
        origin_z,
        back_x,
        back_z,
        left_x,
        left_z,
        base_y,
        chest_back,
    }
}

struct RawTeamDetection {
    frame: IslandFrame,
    spawn: BlockPos,
    forge: BlockPos,
    shop: (f64, f64, f64),
    upgrade: (f64, f64, f64),
    shop_from_barrier: bool,
    upgrade_from_barrier: bool,
    forge_is_pit: bool,
}

fn find_forge_pos(world: &World, bed: DetectedBed, frame: IslandFrame) -> (BlockPos, bool) {
    let mut slab_pts: Vec<BlockPos> = Vec::new();
    let mut all_standable: Vec<BlockPos> = Vec::new();
    let ox_i = frame.origin_x.floor() as i32;
    let oz_i = frame.origin_z.floor() as i32;

    for dx in -28..=28 {
        for dz in -28..=28 {
            if dx * dx + dz * dz > 28 * 28 {
                continue;
            }
            for dy in -3..=3 {
                let p = BlockPos::new(ox_i + dx, frame.base_y + dy, oz_i + dz);
                if p == bed.foot || p == bed.head || !is_good_standable(world, p) {
                    continue;
                }
                let pb = frame.proj_back(p.x as f64 + 0.5, p.z as f64 + 0.5);
                let pl = frame.proj_left(p.x as f64 + 0.5, p.z as f64 + 0.5);
                if pb < 3.0 || pb > 26.0 || pl.abs() > 7.5 {
                    continue;
                }
                all_standable.push(p);
                let below_id = world.get_block(BlockPos::new(p.x, p.y - 1, p.z)).block_id();
                if is_slab_block(below_id) && pl.abs() <= 4.5 && pb >= frame.chest_back.unwrap_or(6.0) - 2.0 {
                    slab_pts.push(p);
                }
            }
        }
    }

    // Group adjacent slab floor blocks at the same Y into connected components (the classic 3x2 / 3x3 Hypixel forge pit!)
    let slab_set: HashSet<BlockPos> = slab_pts.iter().copied().collect();
    let mut visited: HashSet<BlockPos> = HashSet::new();
    let mut best_pit: Option<(f64, BlockPos)> = None;

    for &start in &slab_pts {
        if !visited.insert(start) {
            continue;
        }
        let mut comp = vec![start];
        let mut q = VecDeque::from([start]);
        while let Some(cur) = q.pop_front() {
            for (nx, nz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = BlockPos::new(cur.x + nx, cur.y, cur.z + nz);
                if slab_set.contains(&nb) && visited.insert(nb) {
                    comp.push(nb);
                    q.push_back(nb);
                }
            }
        }

        if comp.len() < 2 || comp.len() > 24 {
            continue;
        }

        let avg_x = comp.iter().map(|p| p.x as f64 + 0.5).sum::<f64>() / comp.len() as f64;
        let avg_z = comp.iter().map(|p| p.z as f64 + 0.5).sum::<f64>() / comp.len() as f64;
        let pb = frame.proj_back(avg_x, avg_z);
        let pl = frame.proj_left(avg_x, avg_z);

        // Count how enclosed this slab patch is on back/left/right at y+1 (head height walls)
        let mut wall_enclosure = 0i32;
        for &p in &comp {
            for (nx, nz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = BlockPos::new(p.x + nx, p.y, p.z + nz);
                if !slab_set.contains(&nb) {
                    let s0 = world.get_block(nb).block_id();
                    let s1 = world.get_block(BlockPos::new(nb.x, nb.y + 1, nb.z)).block_id();
                    if block::is_solid(s0) && block::is_solid(s1) {
                        wall_enclosure += 1;
                    }
                }
            }
        }

        // Typical Hypixel forge is 3x2 (6 blocks) or 3x3 (9 blocks) centered at pl ≈ 0, behind chests,
        // enclosed on 3 sides by walls.
        let size_score = if (4..=12).contains(&comp.len()) {
            24.0
        } else if (2..=18).contains(&comp.len()) {
            14.0
        } else {
            4.0
        };
        let back_target = frame.chest_back.map_or(14.0, |cb| cb + 5.0);
        let score = size_score
            + (wall_enclosure.min(12) as f64) * 3.0
            - pl.abs() * 10.0
            - (pb - back_target).abs() * 1.5
            - ((comp[0].y - frame.base_y).abs() as f64) * 6.0;

        // Pick the standable block inside `comp` closest to (avg_x, avg_z)
        let center_p = *comp
            .iter()
            .min_by(|a, b| {
                let da = (a.x as f64 + 0.5 - avg_x).powi(2) + (a.z as f64 + 0.5 - avg_z).powi(2);
                let db = (b.x as f64 + 0.5 - avg_x).powi(2) + (b.z as f64 + 0.5 - avg_z).powi(2);
                da.total_cmp(&db)
            })
            .unwrap();

        if best_pit.is_none_or(|(bs, _)| score > bs) {
            best_pit = Some((score, center_p));
        }
    }

    if let Some((sc, pos)) = best_pit {
        if sc > 10.0 {
            return (pos, true);
        }
    }

    // Fallback: best centered recessed bay behind the chests/spawn with forge material or walls on 3 sides.
    let back_target = frame.chest_back.map_or(14.5, |cb| cb + 5.5);
    let best = all_standable
        .into_iter()
        .max_by(|&a, &b| {
            let score = |p: BlockPos| -> f64 {
                let px = p.x as f64 + 0.5;
                let pz = p.z as f64 + 0.5;
                let pb = frame.proj_back(px, pz);
                let pl = frame.proj_left(px, pz);
                let below_id = world.get_block(BlockPos::new(p.x, p.y - 1, p.z)).block_id();
                let mat_bonus = if is_forge_material(below_id) { 12.0 } else { 0.0 };
                let open = count_open_neighbors(world, p);
                // Check solid wall behind p along +back
                let behind_p = BlockPos::new(
                    (px + frame.back_x * 2.0).floor() as i32,
                    p.y + 1,
                    (pz + frame.back_z * 2.0).floor() as i32,
                );
                let wall_back = if block::is_solid(world.get_block(behind_p).block_id()) {
                    6.0
                } else {
                    0.0
                };
                mat_bonus + wall_back + (open as f64) * 1.5
                    - pl.abs() * 6.0
                    - (pb - back_target).abs() * 1.8
                    - ((p.y - frame.base_y).abs() as f64) * 4.0
            };
            score(a).total_cmp(&score(b))
        })
        .unwrap_or(bed.foot);

    (best, false)
}

/// Detects Shop NPC (LEFT, proj_left > 0) and Upgrade NPC (RIGHT, proj_left < 0) via BOTH
/// Hypixel `BARRIER (166)` booth conventions:
/// - Pattern 1 (30 maps): `[good_floor, AIR, AIR, BARRIER]` -> NPC stands directly at `(b.x, b.y - 2, b.z)`
/// - Pattern 2 (32 maps): `[solid, SLAB/STAIR, AIR, BARRIER]` -> NPC stands 1 block outward behind the counter!
///
/// Falls back to symmetrical base alcoves on the 8 maps without NPC barrier markers.
#[allow(clippy::type_complexity)]
fn find_npc_positions(
    world: &World,
    bed: DetectedBed,
    frame: IslandFrame,
    forge_pos: BlockPos,
    barriers: &[BlockPos],
    dirty: &mut bool,
) -> ((f64, f64, f64), (f64, f64, f64), bool, bool) {
    let forge_back = frame.proj_back(forge_pos.x as f64 + 0.5, forge_pos.z as f64 + 0.5);
    let max_back = (forge_back + 5.0).max(18.0);
    let ox_i = frame.origin_x.floor() as i32;
    let oz_i = frame.origin_z.floor() as i32;

    // Collect booth tiles from BOTH Pattern 1 (directly under BARRIER) and Pattern 2 (1 block behind BARRIER counter)
    let mut booth_set: HashSet<BlockPos> = HashSet::new();
    for &b in barriers {
        let bx = b.x as f64 + 0.5;
        let bz = b.z as f64 + 0.5;
        if (bx - frame.origin_x).hypot(bz - frame.origin_z) > 30.0 {
            continue;
        }
        let pb = frame.proj_back(bx, bz);
        let pl = frame.proj_left(bx, bz);
        if pb < 1.0 || pb > max_back || pl.abs() < 1.5 || pl.abs() > 14.5 {
            continue;
        }

        // Pattern 1: floor at b.y - 3, feet AIR (or stray CARPET inside booth like Airshow Yellow) at b.y - 2,
        // head AIR at b.y - 1, BARRIER at b.y.
        let stand = BlockPos::new(b.x, b.y - 2, b.z);
        if (stand.y - frame.base_y).abs() <= 2 {
            let below_id = world
                .get_block(BlockPos::new(stand.x, stand.y - 1, stand.z))
                .block_id();
            let feet_id = world.get_block(stand).block_id();
            let head_air = world
                .get_block(BlockPos::new(stand.x, stand.y + 1, stand.z))
                .is_air();
            if block::is_solid(below_id)
                && !is_bad_floor_block(below_id)
                && !is_stairs_block(below_id)
                && head_air
                && (feet_id == block::AIR || feet_id == block::CARPET)
            {
                // Defer clearing booth CARPET until after winning booth clusters are selected
                // so unselected candidate tiles never get mutated.
                booth_set.insert(stand);
                continue;
            }
        }

        // Pattern 2: counter SLAB/STAIR at b.y - 2, AIR at b.y - 1, BARRIER at b.y
        // -> NPC booth floor is 1 cardinal step behind the counter (away from base centerline OR toward +back)!
        let counter = BlockPos::new(b.x, b.y - 2, b.z);
        let mid = BlockPos::new(b.x, b.y - 1, b.z);
        let counter_id = world.get_block(counter).block_id();
        if (counter.y - frame.base_y).abs() <= 2
            && world.get_block(mid).is_air()
            && (is_slab_block(counter_id) || is_stairs_block(counter_id))
        {
            for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = BlockPos::new(counter.x + dx, counter.y, counter.z + dz);
                if !is_good_standable(world, nb) {
                    continue;
                }
                let nb_below = world.get_block(BlockPos::new(nb.x, nb.y - 1, nb.z)).block_id();
                if is_stairs_block(nb_below) {
                    continue;
                }
                let nbx = nb.x as f64 + 0.5;
                let nbz = nb.z as f64 + 0.5;
                let nb_pb = frame.proj_back(nbx, nbz);
                let nb_pl = frame.proj_left(nbx, nbz);
                if nb_pb < 1.5 || nb_pb > max_back || nb_pl.abs() < 2.0 || nb_pl.abs() > 14.5 {
                    continue;
                }
                // Must step strictly outward from base room (further laterally OR further toward +back)
                let out_lat = nb_pl.abs() - pl.abs();
                let out_back = nb_pb - pb;
                if out_lat <= 0.5 && out_back <= 0.5 {
                    continue;
                }
                // Opposite side of the counter (room side) must be open at head height so counter faces into base!
                let opp_head = BlockPos::new(counter.x - dx, counter.y + 1, counter.z - dz);
                if !world.get_block(opp_head).is_air() {
                    continue;
                }
                booth_set.insert(nb);
            }
        }
    }

    let mut booth_tiles: Vec<BlockPos> = booth_set.iter().copied().collect();
    booth_tiles.sort_by_key(|p| (p.y, p.x, p.z));

    // Group booth tiles into 4-connected components at the same Y; discard huge wall strips (> 8 tiles)
    let tile_set = booth_set;
    let mut visited: HashSet<BlockPos> = HashSet::new();
    let mut clusters: Vec<Vec<BlockPos>> = Vec::new();

    for &t in &booth_tiles {
        if !visited.insert(t) {
            continue;
        }
        let mut comp = vec![t];
        let mut q = VecDeque::from([t]);
        while let Some(cur) = q.pop_front() {
            for (nx, nz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                let nb = BlockPos::new(cur.x + nx, cur.y, cur.z + nz);
                if tile_set.contains(&nb) && visited.insert(nb) {
                    comp.push(nb);
                    q.push_back(nb);
                }
            }
        }
        if (1..=8).contains(&comp.len()) {
            clusters.push(comp);
        }
    }

    let ideal_back = if let Some(cb) = frame.chest_back {
        (cb + forge_back) * 0.5
    } else {
        (forge_back - 3.5).max(6.0)
    };

    let pick_barrier_side = |want_left: bool| -> Option<usize> {
        let mut best: Option<(f64, usize)> = None;
        for (idx, comp) in clusters.iter().enumerate() {
            let avg_x = comp.iter().map(|p| p.x as f64 + 0.5).sum::<f64>() / comp.len() as f64;
            let avg_z = comp.iter().map(|p| p.z as f64 + 0.5).sum::<f64>() / comp.len() as f64;
            let pb = frame.proj_back(avg_x, avg_z);
            let pl = frame.proj_left(avg_x, avg_z);
            if (want_left && pl < 1.5) || (!want_left && pl > -1.5) {
                continue;
            }
            // Prefer booths of size 2..=4 (classic 1x2 or 1x3 NPC booth) at base_y, lateral 3..9 blocks
            let size_bonus = match comp.len() {
                2 | 3 => 16.0,
                1 | 4 => 10.0,
                _ => 2.0,
            };
            // Check BOTH sideways-facing (toward base centerline ∓left) AND forward-facing (+fwd, e.g. Glacier/Eastwood)!
            let eval_front = |dx: f64, dz: f64| -> f64 {
                let fp = BlockPos::new(
                    (avg_x + dx * 1.1).floor() as i32,
                    comp[0].y,
                    (avg_z + dz * 1.1).floor() as i32,
                );
                let fh = BlockPos::new(fp.x, fp.y + 1, fp.z);
                let fid = world.get_block(fp).block_id();
                let fha = world.get_block(fh).is_air();
                if fha && (fid == block::AIR || is_slab_block(fid) || is_stairs_block(fid)) {
                    14.0
                } else if fha {
                    4.0
                } else {
                    -20.0
                }
            };
            let in_dx = if want_left { -frame.left_x } else { frame.left_x };
            let in_dz = if want_left { -frame.left_z } else { frame.left_z };
            let counter_bonus = eval_front(in_dx, in_dz).max(eval_front(frame.fwd_x(), frame.fwd_z()));

            let score = size_bonus
                + counter_bonus
                - (pb - ideal_back).abs() * 1.8
                - (pl.abs() - 5.5).abs() * 1.6
                - ((comp[0].y - frame.base_y).abs() as f64) * 12.0;

            if best.is_none_or(|(bs, _)| score > bs) {
                best = Some((score, idx));
            }
        }
        best.filter(|(sc, _)| *sc > 0.0).map(|(_, idx)| idx)
    };

    let shop_idx = pick_barrier_side(true);
    let upgrade_idx = pick_barrier_side(false);

    let mut finalize_booth = |maybe_idx: Option<usize>| -> Option<(f64, f64, f64)> {
        let idx = maybe_idx?;
        let comp = &clusters[idx];
        for &tile in comp {
            if world.get_block(tile).block_id() == block::CARPET {
                world.set_block(tile, BlockState::AIR);
                *dirty = true;
            }
        }
        Some(center_of_booth_cluster(world, comp))
    };

    let mut shop = finalize_booth(shop_idx);
    let mut upgrade = finalize_booth(upgrade_idx);
    let shop_from_barrier = shop.is_some();
    let upgrade_from_barrier = upgrade.is_some();

    // If one side was found via barriers and the other wasn't, try mirroring across the base axis first!
    if let (Some(s), None) = (shop, upgrade) {
        let pb = frame.proj_back(s.0, s.2);
        let pl = frame.proj_left(s.0, s.2);
        let (mx, mz) = frame.to_world_xz(pb, -pl);
        if let Some(p) = nearest_good_standable(world, mx, s.1.round() as i32, mz, 2) {
            upgrade = Some((p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5));
        }
    } else if let (None, Some(u)) = (shop, upgrade) {
        let pb = frame.proj_back(u.0, u.2);
        let pl = frame.proj_left(u.0, u.2);
        let (mx, mz) = frame.to_world_xz(pb, -pl);
        if let Some(p) = nearest_good_standable(world, mx, u.1.round() as i32, mz, 2) {
            shop = Some((p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5));
        }
    }

    // Fallback for maps without NPC barrier markers (Cliffside, Cryptic, Darkened, Dreamgrove, Relic, Rise, Ruins, Trick or Yeet)
    if shop.is_none() || upgrade.is_none() {
        let fallback_side = |want_left: bool| -> (f64, f64, f64) {
            let mut best: Option<(f64, BlockPos)> = None;
            for dx in -24..=24 {
                for dz in -24..=24 {
                    if dx * dx + dz * dz > 24 * 24 {
                        continue;
                    }
                    for dy in -1..=1 {
                        let p = BlockPos::new(ox_i + dx, frame.base_y + dy, oz_i + dz);
                        if p == bed.foot || p == bed.head || p == forge_pos || !is_good_standable(world, p) {
                            continue;
                        }
                        let below_id = world.get_block(BlockPos::new(p.x, p.y - 1, p.z)).block_id();
                        if is_stairs_block(below_id) {
                            continue;
                        }
                        let px = p.x as f64 + 0.5;
                        let pz = p.z as f64 + 0.5;
                        let df = (px - (forge_pos.x as f64 + 0.5))
                            .hypot(pz - (forge_pos.z as f64 + 0.5));
                        if df < 2.2 {
                            continue;
                        }
                        let pb = frame.proj_back(px, pz);
                        let pl = frame.proj_left(px, pz);
                        if pb < 3.0 || pb > forge_back + 1.0 {
                            continue;
                        }
                        if (want_left && pl < 2.0) || (!want_left && pl > -2.0) {
                            continue;
                        }
                        if pl.abs() > 8.0 {
                            continue;
                        }
                        // Ensure clear open floor toward base center or forward so player can easily see & click NPC
                        let in_dx = if want_left { -frame.left_x } else { frame.left_x };
                        let in_dz = if want_left { -frame.left_z } else { frame.left_z };
                        let step1 = BlockPos::new(
                            (px + in_dx).floor() as i32,
                            p.y,
                            (pz + in_dz).floor() as i32,
                        );
                        let fwd1 = BlockPos::new(
                            (px + frame.fwd_x()).floor() as i32,
                            p.y,
                            (pz + frame.fwd_z()).floor() as i32,
                        );
                        let step_open = is_standable_pos(world, step1) || is_standable_pos(world, fwd1);
                        let open = count_open_neighbors(world, p);
                        let sc = (if step_open { 12.0 } else { -12.0 })
                            + (open as f64) * 2.0
                            - (pb - ideal_back).abs() * 2.0
                            - (pl.abs() - 4.0).abs() * 2.2
                            - (dy.abs() as f64) * 25.0;
                        if best.is_none_or(|(bs, _)| sc > bs) {
                            best = Some((sc, p));
                        }
                    }
                }
            }
            let p = best.map(|(_, p)| p).unwrap_or(forge_pos);
            (p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5)
        };

        if shop.is_none() {
            shop = Some(fallback_side(true));
        }
        if upgrade.is_none() {
            upgrade = Some(fallback_side(false));
        }
    }

    (
        shop.unwrap(),
        upgrade.unwrap(),
        shop_from_barrier,
        upgrade_from_barrier,
    )
}

fn center_of_booth_cluster(world: &World, comp: &[BlockPos]) -> (f64, f64, f64) {
    let avg_x = comp.iter().map(|p| p.x as f64 + 0.5).sum::<f64>() / comp.len() as f64;
    let avg_z = comp.iter().map(|p| p.z as f64 + 0.5).sum::<f64>() / comp.len() as f64;
    let y = comp[0].y;

    // Snap avg_x/avg_z to 0.5 grid (either integer .0 seam between 2 standable blocks or .5 center)
    let sx = (avg_x * 2.0).round() / 2.0;
    let sz = (avg_z * 2.0).round() / 2.0;
    let floored = BlockPos::new(sx.floor() as i32, y, sz.floor() as i32);
    if is_good_standable(world, floored) && comp.contains(&floored) {
        return (sx, y as f64, sz);
    }

    let best = *comp
        .iter()
        .min_by(|a, b| {
            let da = (a.x as f64 + 0.5 - avg_x).powi(2) + (a.z as f64 + 0.5 - avg_z).powi(2);
            let db = (b.x as f64 + 0.5 - avg_x).powi(2) + (b.z as f64 + 0.5 - avg_z).powi(2);
            da.total_cmp(&db)
        })
        .unwrap();
    (best.x as f64 + 0.5, best.y as f64, best.z as f64 + 0.5)
}

fn nearest_good_standable(
    world: &World,
    tx: f64,
    ty: i32,
    tz: f64,
    max_r: i32,
) -> Option<BlockPos> {
    let bx = tx.floor() as i32;
    let bz = tz.floor() as i32;
    // Pass 1: strictly same Y (`dy == 0`) so mirrored/consensus NPCs never jump onto a 1-block ledge!
    for dy_pass in [false, true] {
        let mut best: Option<(f64, BlockPos)> = None;
        for dx in -max_r..=max_r {
            for dz in -max_r..=max_r {
                let dys: &[i32] = if dy_pass { &[-1, 1] } else { &[0] };
                for &dy in dys {
                    let p = BlockPos::new(bx + dx, ty + dy, bz + dz);
                    if !is_good_standable(world, p) {
                        continue;
                    }
                    let d = (p.x as f64 + 0.5 - tx).powi(2)
                        + (p.z as f64 + 0.5 - tz).powi(2)
                        + (dy as f64 * 4.0).powi(2);
                    if best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, p));
                    }
                }
            }
        }
        if let Some((_, p)) = best {
            return Some(p);
        }
    }
    None
}

fn find_spawn_pos(
    world: &World,
    bed: DetectedBed,
    frame: IslandFrame,
    forge_pos: BlockPos,
    shop: (f64, f64, f64),
    upgrade: (f64, f64, f64),
) -> BlockPos {
    let forge_back = frame.proj_back(forge_pos.x as f64 + 0.5, forge_pos.z as f64 + 0.5);
    let npc_back =
        (frame.proj_back(shop.0, shop.2) + frame.proj_back(upgrade.0, upgrade.2)) * 0.5;
    // Ideal spawn: centered between the two NPCs, at least 3 blocks in front of the forge and >=4 behind bed
    let target_back = npc_back
        .min(forge_back - 3.2)
        .max(4.5)
        .clamp(4.0, (forge_back - 2.5).max(4.5));
    let ox_i = frame.origin_x.floor() as i32;
    let oz_i = frame.origin_z.floor() as i32;

    let mut best: Option<(f64, BlockPos)> = None;
    for dx in -24..=24 {
        for dz in -24..=24 {
            if dx * dx + dz * dz > 24 * 24 {
                continue;
            }
            for dy in -2..=2 {
                let p = BlockPos::new(ox_i + dx, frame.base_y + dy, oz_i + dz);
                if p == bed.foot || p == bed.head || p == forge_pos || !is_good_standable(world, p) {
                    continue;
                }
                let below_id = world.get_block(BlockPos::new(p.x, p.y - 1, p.z)).block_id();
                if is_stairs_block(below_id) {
                    continue;
                }
                let px = p.x as f64 + 0.5;
                let pz = p.z as f64 + 0.5;
                let df = (px - (forge_pos.x as f64 + 0.5)).hypot(pz - (forge_pos.z as f64 + 0.5));
                let ds = (px - shop.0).hypot(pz - shop.2);
                let du = (px - upgrade.0).hypot(pz - upgrade.2);
                if df < 2.8 || ds < 1.8 || du < 1.8 {
                    continue;
                }
                let pb = frame.proj_back(px, pz);
                let pl = frame.proj_left(px, pz);
                if pb < 2.5 || pb > forge_back - 1.0 || pl.abs() > 4.0 {
                    continue;
                }
                let open = count_open_neighbors(world, p);
                let sc = (open as f64) * 5.0
                    - pl.abs() * 8.0
                    - (pb - target_back).abs() * 2.2
                    - (dy.abs() as f64) * 25.0;
                if best.is_none_or(|(bs, _)| sc > bs) {
                    best = Some((sc, p));
                }
            }
        }
    }

    best.map(|(_, p)| p).unwrap_or_else(|| {
        let (tx, tz) = frame.to_world_xz(target_back, 0.0);
        nearest_good_standable(world, tx, frame.base_y, tz, 6).unwrap_or(bed.foot)
    })
}

fn median_f64(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.total_cmp(b));
    let n = vals.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        vals[n / 2]
    } else {
        (vals[n / 2 - 1] + vals[n / 2]) * 0.5
    }
}

#[allow(clippy::too_many_arguments)]
fn analyze_all_teams(
    world: &World,
    beds: &[DetectedBed],
    colors: &[&'static str],
    chests: &[BlockPos],
    echests: &[BlockPos],
    barriers: &[BlockPos],
    map_cx: i32,
    map_cz: i32,
) -> (Vec<AnalyzedTeam>, bool) {
    let mut dirty = false;
    let mut raw: Vec<RawTeamDetection> = Vec::with_capacity(beds.len());
    for &bed in beds {
        let frame = build_island_frame(world, bed, chests, echests, map_cx, map_cz);
        let (forge, forge_is_pit) = find_forge_pos(world, bed, frame);
        let (shop, upgrade, shop_b, upg_b) =
            find_npc_positions(world, bed, frame, forge, barriers, &mut dirty);
        let spawn = find_spawn_pos(world, bed, frame, forge, shop, upgrade);
        raw.push(RawTeamDetection {
            frame,
            spawn,
            forge,
            shop,
            upgrade,
            shop_from_barrier: shop_b,
            upgrade_from_barrier: upg_b,
            forge_is_pit,
        });
    }

    // Cross-team symmetry consensus: compute median local offsets (d_back, d_left, dy_from_base)
    // across reliable detections, and snap any outlier/non-barrier island to the congruent consensus spot!
    if raw.len() >= 2 {
        let any_forge_pit = raw.iter().any(|r| r.forge_is_pit);
        let mut forge_b: Vec<f64> = raw
            .iter()
            .filter(|r| !any_forge_pit || r.forge_is_pit)
            .map(|r| r.frame.proj_back(r.forge.x as f64 + 0.5, r.forge.z as f64 + 0.5))
            .collect();
        let mut forge_l: Vec<f64> = raw
            .iter()
            .filter(|r| !any_forge_pit || r.forge_is_pit)
            .map(|r| r.frame.proj_left(r.forge.x as f64 + 0.5, r.forge.z as f64 + 0.5))
            .collect();
        let mut forge_dy: Vec<f64> = raw
            .iter()
            .filter(|r| !any_forge_pit || r.forge_is_pit)
            .map(|r| (r.forge.y - r.frame.base_y) as f64)
            .collect();
        let med_fb = median_f64(&mut forge_b);
        let med_fl = median_f64(&mut forge_l);
        let med_fdy = median_f64(&mut forge_dy).round() as i32;

        let any_shop_barrier = raw.iter().any(|r| r.shop_from_barrier);
        let mut shop_b: Vec<f64> = raw
            .iter()
            .filter(|r| !any_shop_barrier || r.shop_from_barrier)
            .map(|r| r.frame.proj_back(r.shop.0, r.shop.2))
            .collect();
        let mut shop_l: Vec<f64> = raw
            .iter()
            .filter(|r| !any_shop_barrier || r.shop_from_barrier)
            .map(|r| r.frame.proj_left(r.shop.0, r.shop.2))
            .collect();
        let mut shop_dy: Vec<f64> = raw
            .iter()
            .filter(|r| !any_shop_barrier || r.shop_from_barrier)
            .map(|r| r.shop.1 - r.frame.base_y as f64)
            .collect();
        let med_sb = median_f64(&mut shop_b);
        let med_sl = median_f64(&mut shop_l);
        let med_sdy = median_f64(&mut shop_dy).round() as i32;

        let any_upg_barrier = raw.iter().any(|r| r.upgrade_from_barrier);
        let mut upg_b: Vec<f64> = raw
            .iter()
            .filter(|r| !any_upg_barrier || r.upgrade_from_barrier)
            .map(|r| r.frame.proj_back(r.upgrade.0, r.upgrade.2))
            .collect();
        let mut upg_l: Vec<f64> = raw
            .iter()
            .filter(|r| !any_upg_barrier || r.upgrade_from_barrier)
            .map(|r| r.frame.proj_left(r.upgrade.0, r.upgrade.2))
            .collect();
        let mut upg_dy: Vec<f64> = raw
            .iter()
            .filter(|r| !any_upg_barrier || r.upgrade_from_barrier)
            .map(|r| r.upgrade.1 - r.frame.base_y as f64)
            .collect();
        let med_ub = median_f64(&mut upg_b);
        let med_ul = median_f64(&mut upg_l);
        let med_udy = median_f64(&mut upg_dy).round() as i32;

        let mut sp_b: Vec<f64> = raw
            .iter()
            .map(|r| r.frame.proj_back(r.spawn.x as f64 + 0.5, r.spawn.z as f64 + 0.5))
            .collect();
        let mut sp_l: Vec<f64> = raw
            .iter()
            .map(|r| r.frame.proj_left(r.spawn.x as f64 + 0.5, r.spawn.z as f64 + 0.5))
            .collect();
        let mut sp_dy: Vec<f64> = raw
            .iter()
            .map(|r| (r.spawn.y - r.frame.base_y) as f64)
            .collect();
        let med_spb = median_f64(&mut sp_b);
        let med_spl = median_f64(&mut sp_l);
        let med_spdy = median_f64(&mut sp_dy).round() as i32;

        for r in raw.iter_mut() {
            // Snap outlier forge
            let fb = r.frame.proj_back(r.forge.x as f64 + 0.5, r.forge.z as f64 + 0.5);
            let fl = r.frame.proj_left(r.forge.x as f64 + 0.5, r.forge.z as f64 + 0.5);
            let fdy = r.forge.y - r.frame.base_y;
            if (!r.forge_is_pit && any_forge_pit)
                || (fb - med_fb).abs() > 1.4
                || (fl - med_fl).abs() > 1.4
                || (fdy - med_fdy).abs() > 0
            {
                let (tx, tz) = r.frame.to_world_xz(med_fb, med_fl);
                if let Some(p) = nearest_good_standable(world, tx, r.frame.base_y + med_fdy, tz, 2) {
                    r.forge = p;
                }
            }
            // Snap outlier / non-barrier shop
            let sb = r.frame.proj_back(r.shop.0, r.shop.2);
            let sl = r.frame.proj_left(r.shop.0, r.shop.2);
            let sdy = r.shop.1.round() as i32 - r.frame.base_y;
            if (!r.shop_from_barrier && any_shop_barrier)
                || (sb - med_sb).abs() > 1.2
                || (sl - med_sl).abs() > 1.2
                || (sdy - med_sdy).abs() > 0
            {
                let (tx, tz) = r.frame.to_world_xz(med_sb, med_sl);
                let sy = r.frame.base_y + med_sdy;
                let sx = (tx * 2.0).round() / 2.0;
                let sz = (tz * 2.0).round() / 2.0;
                let exact = BlockPos::new(sx.floor() as i32, sy, sz.floor() as i32);
                if is_good_standable(world, exact) {
                    r.shop = (sx, sy as f64, sz);
                } else if let Some(p) = nearest_good_standable(world, tx, sy, tz, 2) {
                    r.shop = (p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5);
                }
            }
            // Snap outlier / non-barrier upgrade
            let ub = r.frame.proj_back(r.upgrade.0, r.upgrade.2);
            let ul = r.frame.proj_left(r.upgrade.0, r.upgrade.2);
            let udy = r.upgrade.1.round() as i32 - r.frame.base_y;
            if (!r.upgrade_from_barrier && any_upg_barrier)
                || (ub - med_ub).abs() > 1.2
                || (ul - med_ul).abs() > 1.2
                || (udy - med_udy).abs() > 0
            {
                let (tx, tz) = r.frame.to_world_xz(med_ub, med_ul);
                let uy = r.frame.base_y + med_udy;
                let ux = (tx * 2.0).round() / 2.0;
                let uz = (tz * 2.0).round() / 2.0;
                let exact = BlockPos::new(ux.floor() as i32, uy, uz.floor() as i32);
                if is_good_standable(world, exact) {
                    r.upgrade = (ux, uy as f64, uz);
                } else if let Some(p) = nearest_good_standable(world, tx, uy, tz, 2) {
                    r.upgrade = (p.x as f64 + 0.5, p.y as f64, p.z as f64 + 0.5);
                }
            }
            // Snap outlier spawn
            let spb = r.frame.proj_back(r.spawn.x as f64 + 0.5, r.spawn.z as f64 + 0.5);
            let spl = r.frame.proj_left(r.spawn.x as f64 + 0.5, r.spawn.z as f64 + 0.5);
            let spdy = r.spawn.y - r.frame.base_y;
            if (spb - med_spb).abs() > 1.4 || (spl - med_spl).abs() > 1.4 || (spdy - med_spdy).abs() > 0 {
                let (tx, tz) = r.frame.to_world_xz(med_spb, med_spl);
                if let Some(p) = nearest_good_standable(world, tx, r.frame.base_y + med_spdy, tz, 2) {
                    r.spawn = p;
                }
            }
        }
    }

    let mut out = Vec::with_capacity(beds.len());
    for (idx, r) in raw.into_iter().enumerate() {
        let bed = beds[idx];
        let spawn_xz = (r.spawn.x as f64 + 0.5, r.spawn.z as f64 + 0.5);
        let shop_yaw = yaw_toward_f64((r.shop.0, r.shop.2), spawn_xz);
        let upg_yaw = yaw_toward_f64((r.upgrade.0, r.upgrade.2), spawn_xz);
        let spawn_yaw = r.frame.spawn_yaw();

        out.push(AnalyzedTeam {
            color: colors[idx],
            spawn: (spawn_xz.0, r.spawn.y as f64, spawn_xz.1, spawn_yaw),
            bed_foot: bed.foot,
            bed_head: bed.head,
            forge: (
                r.forge.x as f64 + 0.5,
                r.forge.y as f64,
                r.forge.z as f64 + 0.5,
            ),
            shop_npc: (r.shop.0, r.shop.1, r.shop.2, shop_yaw),
            upgrade_npc: (r.upgrade.0, r.upgrade.1, r.upgrade.2, upg_yaw),
        });
    }

    // Sort deterministically by canonical color order (red, blue, green, yellow, aqua, white, pink, gray)
    out.sort_by_key(|t| {
        TEAM_COLOR_ORDER_8
            .iter()
            .position(|&c| c == t.color)
            .unwrap_or(99)
    });
    (out, dirty)
}

fn cluster_xz(pts: &[BlockPos], radius: i32) -> Vec<Vec<BlockPos>> {
    let mut used = vec![false; pts.len()];
    let mut clusters = Vec::new();
    for i in 0..pts.len() {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut grp = vec![pts[i]];
        let mut q = VecDeque::from([pts[i]]);
        while let Some(c) = q.pop_front() {
            for j in 0..pts.len() {
                if !used[j] && (pts[j].x - c.x).abs() <= radius && (pts[j].z - c.z).abs() <= radius
                {
                    used[j] = true;
                    grp.push(pts[j]);
                    q.push_back(pts[j]);
                }
            }
        }
        clusters.push(grp);
    }
    clusters
}

/// Counts walkable floor tiles around block `p` at `p.y` or `p.y - 1` (distinguishes ground pedestals
/// from floating balloons, towers, or roof spires).
fn walkable_surround_score(world: &World, p: BlockPos) -> i32 {
    let mut score = 0;
    for dx in -2..=2 {
        for dz in -2..=2 {
            if dx == 0 && dz == 0 {
                continue;
            }
            for dy in -1..=1 {
                let stand = BlockPos::new(p.x + dx, p.y + 1 + dy, p.z + dz);
                if is_good_standable(world, stand) {
                    score += if dx.abs() <= 1 && dz.abs() <= 1 { 3 } else { 1 };
                    break;
                }
            }
        }
    }
    score
}

#[allow(clippy::too_many_arguments)]
fn resolve_diamond_generators(
    world: &World,
    dia_blocks: &[BlockPos],
    beds: &[DetectedBed],
    map_cx: i32,
    map_cz: i32,
    avg_bed_y: i32,
    avg_bed_radius: f64,
    wl_floor_y: i32,
    target_count: usize,
) -> (Vec<(f64, f64, f64)>, bool) {
    // Filter out blocks inside team bases or way above/below playfield
    let filtered: Vec<BlockPos> = dia_blocks
        .iter()
        .copied()
        .filter(|&p| {
            let near_bed = beds.iter().any(|b| {
                let dx = b.foot.x - p.x;
                let dz = b.foot.z - p.z;
                dx * dx + dz * dz < 12 * 12
            });
            let dist_c = ((p.x - map_cx) as f64).hypot((p.z - map_cz) as f64);
            !near_bed && dist_c >= 8.0 && p.y < wl_floor_y - 4 && p.y >= avg_bed_y - 45
        })
        .collect();

    let mut clusters = cluster_xz(&filtered, 10);
    // Score each cluster: prefer larger clusters away from center (real diamond islands)
    clusters.sort_by(|a, b| {
        let ca_x = a.iter().map(|p| p.x as f64).sum::<f64>() / a.len() as f64;
        let ca_z = a.iter().map(|p| p.z as f64).sum::<f64>() / a.len() as f64;
        let cb_x = b.iter().map(|p| p.x as f64).sum::<f64>() / b.len() as f64;
        let cb_z = b.iter().map(|p| p.z as f64).sum::<f64>() / b.len() as f64;
        let da = (ca_x - map_cx as f64).hypot(ca_z - map_cz as f64);
        let db = (cb_x - map_cx as f64).hypot(cb_z - map_cz as f64);
        // Primary: cluster block count (real islands have matching counts), secondary: distance
        b.len().cmp(&a.len()).then_with(|| db.total_cmp(&da))
    });

    // If more clusters than target_count (e.g., easter_basket / horizon / enchanted with minor decor),
    // pick the best symmetrical subset of size `target_count` from top clusters.
    let selected_clusters: Vec<Vec<BlockPos>> = if clusters.len() <= target_count {
        clusters
    } else {
        select_symmetrical_clusters(&clusters, map_cx, map_cz, target_count)
    };

    let mut chosen: Vec<BlockPos> = Vec::new();
    let mut dirty = false;

    for grp in &selected_clusters {
        if let Some(p) = pick_pedestal_for_cluster(world, grp, block::DIAMOND_BLOCK, avg_bed_y, wl_floor_y) {
            chosen.push(p);
        }
    }

    // Fallback only if fewer than target_count diamond islands were found in the raw world
    if chosen.len() < target_count {
        let dirs: Vec<(f64, f64)> = if target_count == 2 {
            let b0 = beds[0].foot;
            let dx = (b0.x - map_cx) as f64;
            let dz = (b0.z - map_cz) as f64;
            let len = dx.hypot(dz).max(1.0);
            vec![(-dz / len, dx / len), (dz / len, -dx / len)]
        } else {
            vec![(-0.707, -0.707), (0.707, -0.707), (0.707, 0.707), (-0.707, 0.707)]
        };
        let target_r = (avg_bed_radius * 0.72).clamp(28.0, 72.0);
        for (ux, uz) in dirs {
            if chosen.len() >= target_count {
                break;
            }
            let tx = (map_cx as f64 + ux * target_r).round() as i32;
            let tz = (map_cz as f64 + uz * target_r).round() as i32;
            if chosen.iter().any(|c| ((c.x - tx) as f64).hypot((c.z - tz) as f64) < 16.0) {
                continue;
            }
            if let Some(stand) = nearest_good_standable(world, tx as f64 + 0.5, avg_bed_y, tz as f64 + 0.5, 16) {
                let ped = BlockPos::new(stand.x, stand.y - 1, stand.z);
                world.set_block(ped, BlockState::new(block::DIAMOND_BLOCK, 0));
                dirty = true;
                chosen.push(ped);
            }
        }
    }

    // Sort deterministically by angle around center
    chosen.sort_by(|a, b| {
        let ang_a = ((a.z - map_cz) as f64).atan2((a.x - map_cx) as f64);
        let ang_b = ((b.z - map_cz) as f64).atan2((b.x - map_cx) as f64);
        ang_a.total_cmp(&ang_b)
    });

    (
        chosen
            .into_iter()
            .map(|p| (p.x as f64 + 0.5, (p.y + 1) as f64, p.z as f64 + 0.5))
            .collect(),
        dirty,
    )
}

fn select_symmetrical_clusters(
    clusters: &[Vec<BlockPos>],
    map_cx: i32,
    map_cz: i32,
    k: usize,
) -> Vec<Vec<BlockPos>> {
    let top = clusters.len().min(10);
    let centroids: Vec<(f64, f64, usize)> = clusters[..top]
        .iter()
        .map(|g| {
            let cx = g.iter().map(|p| p.x as f64).sum::<f64>() / g.len() as f64;
            let cz = g.iter().map(|p| p.z as f64).sum::<f64>() / g.len() as f64;
            (cx, cz, g.len())
        })
        .collect();

    let mut best_idxs: Vec<usize> = (0..k).collect();
    let mut best_score = f64::NEG_INFINITY;
    let mut cur = Vec::with_capacity(k);

    #[allow(clippy::too_many_arguments)]
    fn comb(
        start: usize,
        k: usize,
        centroids: &[(f64, f64, usize)],
        map_cx: i32,
        map_cz: i32,
        cur: &mut Vec<usize>,
        best_score: &mut f64,
        best_idxs: &mut Vec<usize>,
    ) {
        if cur.len() == k {
            let mx = cur.iter().map(|&i| centroids[i].0).sum::<f64>() / k as f64;
            let mz = cur.iter().map(|&i| centroids[i].1).sum::<f64>() / k as f64;
            let center_err = (mx - map_cx as f64).hypot(mz - map_cz as f64);
            let radii: Vec<f64> = cur
                .iter()
                .map(|&i| (centroids[i].0 - map_cx as f64).hypot(centroids[i].1 - map_cz as f64))
                .collect();
            let avg_r = radii.iter().sum::<f64>() / k as f64;
            let rad_var = radii.iter().map(|r| (r - avg_r).abs()).sum::<f64>() / k as f64;
            let min_pair = cur
                .iter()
                .enumerate()
                .flat_map(|(a, &ia)| {
                    cur[a + 1..].iter().map(move |&ib| {
                        (centroids[ia].0 - centroids[ib].0).hypot(centroids[ia].1 - centroids[ib].1)
                    })
                })
                .fold(f64::INFINITY, f64::min);
            if min_pair < 14.0 {
                return;
            }
            let total_blocks: f64 = cur.iter().map(|&i| (centroids[i].2 as f64).ln_1p()).sum();
            let score = total_blocks * 12.0 - center_err * 3.0 - rad_var * 2.5;
            if score > *best_score {
                *best_score = score;
                *best_idxs = cur.clone();
            }
            return;
        }
        for i in start..centroids.len() {
            cur.push(i);
            comb(i + 1, k, centroids, map_cx, map_cz, cur, best_score, best_idxs);
            cur.pop();
        }
    }

    comb(0, k, &centroids, map_cx, map_cz, &mut cur, &mut best_score, &mut best_idxs);
    best_idxs.into_iter().map(|i| clusters[i].clone()).collect()
}

/// Picks the exact ground-level generator pedestal block for a Diamond/Emerald island cluster,
/// avoiding floating decorative balloons/crystals/spires high above the platform.
fn pick_pedestal_for_cluster(
    world: &World,
    grp: &[BlockPos],
    target_block_id: u16,
    avg_bed_y: i32,
    wl_floor_y: i32,
) -> Option<BlockPos> {
    let cx = grp.iter().map(|p| p.x as f64).sum::<f64>() / grp.len() as f64;
    let cz = grp.iter().map(|p| p.z as f64).sum::<f64>() / grp.len() as f64;

    // 1. Single-block cluster that is directly standable -> exact pedestal!
    if grp.len() == 1 {
        let p = grp[0];
        if is_standable_pos(world, BlockPos::new(p.x, p.y + 1, p.z)) {
            return Some(p);
        }
    }

    // 2. Find all standable target_block_id blocks in this cluster near playable height
    let stand_targets: Vec<BlockPos> = grp
        .iter()
        .copied()
        .filter(|&p| {
            p.y < wl_floor_y - 4
                && (p.y - avg_bed_y).abs() <= 18
                && is_standable_pos(world, BlockPos::new(p.x, p.y + 1, p.z))
        })
        .collect();

    // Check for an isolated or recessed-center floor pedestal (best signal!)
    let mut best_direct: Option<(f64, BlockPos)> = None;
    for &p in &stand_targets {
        let same_y_adj = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .filter(|&&(dx, dz)| {
                world.get_block(BlockPos::new(p.x + dx, p.y, p.z + dz)).block_id() == target_block_id
            })
            .count();
        let surround = walkable_surround_score(world, p);
        // Must have a real walkable platform around it (not perched on a narrow floating ornament!)
        if surround < 12 && grp.len() > 2 {
            continue;
        }
        let below_same = world
            .get_block(BlockPos::new(p.x, p.y - 1, p.z))
            .block_id()
            == target_block_id;
        let iso_bonus = if surround < 18 {
            0.0 // Narrow floating ornament/bubble (e.g. Aquarium y=74/88 bubbles)
        } else if same_y_adj == 0 && !below_same {
            24.0
        } else if same_y_adj == 4 && !below_same {
            16.0 // center of a 3x3 flat pad
        } else if below_same {
            -4.0 // stacked floor pedestal (still valid on Orchestra/Aquarium/Pernicious!)
        } else {
            0.0
        };
        let dist_c = (p.x as f64 - cx).hypot(p.z as f64 - cz);
        let y_pen = ((p.y - avg_bed_y).abs() as f64) * 1.6;
        // Prefer lower floor over high decorative towers when surround is good
        let height_pref = if p.y <= avg_bed_y + 6 { 8.0 } else { -((p.y - avg_bed_y - 6) as f64) * 1.5 };
        let sc = iso_bonus + (surround.min(44) as f64) * 1.6 + height_pref - dist_c * 1.2 - y_pen;
        if best_direct.is_none_or(|(bs, _)| sc > bs) {
            best_direct = Some((sc, p));
        }
    }

    if let Some((sc, p)) = best_direct {
        if sc >= 18.0 {
            return Some(p);
        }
    }

    // 3. Otherwise, the diamond/emerald blocks form a floating crystal/balloon/arch OVER the generator pad!
    // Project straight down from (cx, cz) onto the flat walkable platform floor directly underneath!
    let cxi = cx.round() as i32;
    let czi = cz.round() as i32;
    let mut best_floor: Option<(f64, BlockPos)> = None;
    for dx in -6..=6 {
        for dz in -6..=6 {
            for y in (avg_bed_y - 16).max(15)..=(avg_bed_y + 14).min(wl_floor_y - 6) {
                let ped = BlockPos::new(cxi + dx, y, czi + dz);
                let stand = BlockPos::new(ped.x, ped.y + 1, ped.z);
                if !is_good_standable(world, stand) {
                    continue;
                }
                let below_id = world.get_block(ped).block_id();
                if is_stairs_block(below_id) {
                    continue;
                }
                let surround = walkable_surround_score(world, ped);
                if surround < 18 {
                    continue;
                }
                let dist = (ped.x as f64 - cx).hypot(ped.z as f64 - cz);
                let target_bonus = if below_id == target_block_id { 18.0 } else { 0.0 };
                let slab_or_accent = if matches!(
                    below_id,
                    block::SEA_LANTERN
                        | block::GLOWSTONE
                        | block::QUARTZ_BLOCK
                        | block::IRON_BLOCK
                        | block::GOLD_BLOCK
                        | block::LAPIS_BLOCK
                        | block::BEACON
                        | block::STONE_SLAB
                        | block::DOUBLE_STONE_SLAB
                ) {
                    6.0
                } else {
                    0.0
                };
                let sc = target_bonus
                    + slab_or_accent
                    + (surround.min(44) as f64) * 1.1
                    - dist * 3.0
                    - ((ped.y - avg_bed_y).abs() as f64) * 1.4;
                if best_floor.is_none_or(|(bs, _)| sc > bs) {
                    best_floor = Some((sc, ped));
                }
            }
        }
    }

    best_floor.map(|(_, p)| p).or_else(|| best_direct.map(|(_, p)| p))
}

#[allow(clippy::too_many_arguments)]
fn resolve_emerald_generators(
    world: &World,
    slug: &str,
    em_blocks: &[BlockPos],
    beds: &[DetectedBed],
    map_cx: i32,
    map_cz: i32,
    avg_bed_y: i32,
    wl_floor_y: i32,
    target_count: usize,
) -> (Vec<(f64, f64, f64)>, bool) {
    let mut dirty = false;

    // Special case: Cauldron is Hypixel's Halloween reskin of Eastwood (WDL omitted emerald blocks).
    // Place 2 flush symmetrical EMERALD_BLOCK pedestals on the diagonal open cauldron rim at (-8,65,-8) & (8,65,8)
    // (standing y=66.0, 8/9 flat walkable surround, equidistant to all 4 cardinal teams).
    if slug == "cauldron" && em_blocks.is_empty() {
        let mut out = Vec::new();
        for (x, y, z) in [(-8, 65, -8), (8, 65, 8)] {
            let ped = BlockPos::new(x, y, z);
            if is_standable_pos(world, BlockPos::new(x, y + 1, z)) {
                world.set_block(ped, BlockState::new(block::EMERALD_BLOCK, 0));
                dirty = true;
                out.push((x as f64 + 0.5, (y + 1) as f64, z as f64 + 0.5));
            }
        }
        if out.len() == target_count {
            return (out, dirty);
        }
    }

    // Filter out blocks inside team bases or way above the playfield (e.g. lighthouse spire y=106, sky balloons)
    let valid_stand: Vec<BlockPos> = em_blocks
        .iter()
        .copied()
        .filter(|&p| {
            let near_bed = beds.iter().any(|b| {
                let dx = b.foot.x - p.x;
                let dz = b.foot.z - p.z;
                dx * dx + dz * dz < 14 * 14
            });
            !near_bed
                && p.y < wl_floor_y - 4
                && (p.y - avg_bed_y).abs() <= 24
                && is_standable_pos(world, BlockPos::new(p.x, p.y + 1, p.z))
        })
        .collect();

    // 1. Identify isolated standable emerald blocks (0 horizontal adjacent emerald blocks at same Y)
    //    that have real walkable surroundings (eliminates decorative rings/walls/trees/roofs).
    let isolated: Vec<(BlockPos, i32)> = valid_stand
        .iter()
        .copied()
        .filter_map(|p| {
            let adj_em = [(1, 0), (-1, 0), (0, 1), (0, -1)]
                .iter()
                .filter(|&&(dx, dz)| {
                    world.get_block(BlockPos::new(p.x + dx, p.y, p.z + dz)).block_id()
                        == block::EMERALD_BLOCK
                })
                .count();
            if adj_em != 0 {
                return None;
            }
            let surround = walkable_surround_score(world, p);
            if surround < 10 {
                return None;
            }
            // Check if recessed inside an emerald ring at y+1 (huge positive signal: Speedway, Gateway, Santa's Rush, Fang OutPost!)
            let ring_above = [(-2, 0), (2, 0), (0, -2), (0, 2), (-1, -1), (1, 1), (-1, 1), (1, -1)]
                .iter()
                .filter(|&&(dx, dz)| {
                    world.get_block(BlockPos::new(p.x + dx, p.y + 1, p.z + dz)).block_id()
                        == block::EMERALD_BLOCK
                })
                .count() as i32;
            Some((p, surround + ring_above * 8))
        })
        .collect();

    // 2. If isolated pedestals exist, try selecting the best symmetrical `target_count` set!
    let mut chosen: Vec<BlockPos> = Vec::new();
    if isolated.len() == target_count {
        chosen = isolated.iter().map(|(p, _)| *p).collect();
    } else if isolated.len() > target_count {
        chosen = select_symmetrical_emerald_points(&isolated, map_cx, map_cz, avg_bed_y, target_count);
    }

    // 3. If isolated wasn't enough (e.g., emerald generators sit inside multi-block clusters like
    //    Ashfire, Bio-Hazard, Cliffside, Crogorm, Easter Basket, Egg Hunt, Aquarium, Fort Doon,
    //    Graveship, Horizon, Katsu, Planet 98, Rise, Sky Festival, Temple, Unchained, Orbit),
    //    cluster all valid emerald blocks in XZ and pick the exact pedestal per cluster!
    if chosen.len() < target_count {
        let em_near_play: Vec<BlockPos> = em_blocks
            .iter()
            .copied()
            .filter(|&p| {
                let near_bed = beds.iter().any(|b| {
                    let dx = b.foot.x - p.x;
                    let dz = b.foot.z - p.z;
                    dx * dx + dz * dz < 14 * 14
                });
                !near_bed && p.y < wl_floor_y - 4 && (p.y - avg_bed_y).abs() <= 24
            })
            .collect();
        let clusters = cluster_xz(&em_near_play, 8);
        if clusters.len() >= target_count {
            let sel = if clusters.len() == target_count {
                clusters
            } else {
                select_symmetrical_clusters(&clusters, map_cx, map_cz, target_count)
            };
            let mut from_clusters = Vec::new();
            for grp in &sel {
                if let Some(p) = pick_pedestal_for_cluster(world, grp, block::EMERALD_BLOCK, avg_bed_y, wl_floor_y) {
                    if !from_clusters.iter().any(|c: &BlockPos| {
                        (c.x - p.x).abs() <= 4 && (c.z - p.z).abs() <= 4 && (c.y - p.y).abs() <= 4
                    }) {
                        from_clusters.push(p);
                    }
                }
            }
            if from_clusters.len() == target_count {
                chosen = from_clusters;
            }
        }
    }

    // 4. Add any isolated pedestals we already found (e.g., Carapace has 1 at (0,73,0) + needs lower mid (0,65,0))
    if chosen.len() < target_count {
        for (p, _) in &isolated {
            if chosen.len() >= target_count {
                break;
            }
            if !chosen.iter().any(|c| {
                (c.x - p.x).abs() <= 4 && (c.z - p.z).abs() <= 4 && (c.y - p.y).abs() <= 4
            }) {
                chosen.push(*p);
            }
        }
    }

    // 5. If a single-center 2-emerald map only had 1 emerald block (e.g. Carapace `(0,73,0)`),
    //    check for another vertical walkable mid floor directly above/below `(map_cx, y, map_cz)`!
    if chosen.len() == 1 && target_count == 2 {
        let p0 = chosen[0];
        if ((p0.x - map_cx) as f64).hypot((p0.z - map_cz) as f64) <= 4.0 {
            let mut best_vert: Option<(i32, BlockPos)> = None;
            for y in (avg_bed_y - 16).max(15)..=(avg_bed_y + 18).min(wl_floor_y - 6) {
                if (y - p0.y).abs() < 5 {
                    continue;
                }
                let cand = BlockPos::new(p0.x, y, p0.z);
                if is_good_standable(world, BlockPos::new(cand.x, cand.y + 1, cand.z)) {
                    let s = walkable_surround_score(world, cand);
                    if s >= 16 && best_vert.is_none_or(|(bs, _)| s > bs) {
                        best_vert = Some((s, cand));
                    }
                }
            }
            if let Some((_, p2)) = best_vert {
                if world.get_block(p2).block_id() != block::EMERALD_BLOCK {
                    world.set_block(p2, BlockState::new(block::EMERALD_BLOCK, 0));
                    dirty = true;
                }
                chosen.push(p2);
            }
        }
    }

    // 6. Final clean fallback: symmetric walkable mid spots (never creates floating mid-air platforms).
    if chosen.len() < target_count {
        let offsets: &[(i32, i32)] = if target_count == 2 {
            &[(-10, -10), (10, 10), (-10, 0), (10, 0)]
        } else {
            &[(-12, -12), (12, -12), (12, 12), (-12, 12)]
        };
        for &(ox, oz) in offsets {
            if chosen.len() >= target_count {
                break;
            }
            if let Some(stand) = nearest_good_standable(
                world,
                (map_cx + ox) as f64 + 0.5,
                avg_bed_y,
                (map_cz + oz) as f64 + 0.5,
                8,
            ) {
                let ped = BlockPos::new(stand.x, stand.y - 1, stand.z);
                if !chosen.iter().any(|c| {
                    (c.x - ped.x).abs() <= 5 && (c.z - ped.z).abs() <= 5 && (c.y - ped.y).abs() <= 4
                }) {
                    world.set_block(ped, BlockState::new(block::EMERALD_BLOCK, 0));
                    dirty = true;
                    chosen.push(ped);
                }
            }
        }
    }

    // Deterministic order: by angle around center, tie-break by Y
    chosen.sort_by(|a, b| {
        let ang_a = ((a.z - map_cz) as f64).atan2((a.x - map_cx) as f64);
        let ang_b = ((b.z - map_cz) as f64).atan2((b.x - map_cx) as f64);
        ang_a.total_cmp(&ang_b).then_with(|| a.y.cmp(&b.y))
    });

    (
        chosen
            .into_iter()
            .map(|p| (p.x as f64 + 0.5, (p.y + 1) as f64, p.z as f64 + 0.5))
            .collect(),
        dirty,
    )
}

/// Selects the best `k` symmetrical emerald generator pedestals from candidate isolated emerald blocks.
fn select_symmetrical_emerald_points(
    cands: &[(BlockPos, i32)],
    map_cx: i32,
    map_cz: i32,
    avg_bed_y: i32,
    k: usize,
) -> Vec<BlockPos> {
    // Deduplicate very close candidates (< 5 blocks in 3D), keeping highest quality score
    let mut sorted = cands.to_vec();
    sorted.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.y.cmp(&b.0.y)));
    let mut dedup: Vec<(BlockPos, i32)> = Vec::new();
    for (p, sc) in sorted {
        if !dedup.iter().any(|(q, _)| {
            (q.x - p.x).abs() <= 4 && (q.z - p.z).abs() <= 4 && (q.y - p.y).abs() <= 4
        }) {
            dedup.push((p, sc));
        }
    }
    if dedup.len() <= k {
        return dedup.into_iter().map(|(p, _)| p).collect();
    }
    // Keep top 16 candidates by score + closeness to playable height so C(16, 4) = 1820 is instant!
    dedup.sort_by(|a, b| {
        let sa = a.1 as f64 - ((a.0.y - avg_bed_y).abs() as f64) * 1.2;
        let sb = b.1 as f64 - ((b.0.y - avg_bed_y).abs() as f64) * 1.2;
        sb.total_cmp(&sa)
    });
    dedup.truncate(16);

    let mut best_score = f64::NEG_INFINITY;
    let mut best_idxs: Vec<usize> = (0..k).collect();
    let mut cur = Vec::with_capacity(k);

    #[allow(clippy::too_many_arguments)]
    fn comb(
        start: usize,
        k: usize,
        dedup: &[(BlockPos, i32)],
        map_cx: i32,
        map_cz: i32,
        avg_bed_y: i32,
        cur: &mut Vec<usize>,
        best_score: &mut f64,
        best_idxs: &mut Vec<usize>,
    ) {
        if cur.len() == k {
            // Check 3D separation (allow stacked vertical pairs if |dy| >= 5!)
            for a in 0..k {
                for b in (a + 1)..k {
                    let pa = dedup[cur[a]].0;
                    let pb = dedup[cur[b]].0;
                    let hd = ((pa.x - pb.x) as f64).hypot((pa.z - pb.z) as f64);
                    let vd = (pa.y - pb.y).abs();
                    if hd < 6.0 && vd < 5 {
                        return;
                    }
                }
            }
            let mx = cur.iter().map(|&i| dedup[i].0.x as f64).sum::<f64>() / k as f64;
            let mz = cur.iter().map(|&i| dedup[i].0.z as f64).sum::<f64>() / k as f64;
            let center_err = (mx - map_cx as f64).hypot(mz - map_cz as f64);

            // Check pairwise antipodal (180-degree) symmetry around (map_cx, map_cz)!
            // Every Hypixel emerald generator layout (whether 2-gen, 4-gen square, 4-gen 2-upper+2-lower
            // like Speedway/Rooftop/Dragonstar/Lighthouse/Rooted, or linear like Acropolis) is C2 symmetric!
            let mut sym_err = 0.0;
            for &ia in cur.iter() {
                let pa = dedup[ia].0;
                let mirror_x = 2 * map_cx - pa.x;
                let mirror_z = 2 * map_cz - pa.z;
                let min_m = cur
                    .iter()
                    .map(|&ib| {
                        let pb = dedup[ib].0;
                        ((pb.x - mirror_x) as f64).hypot((pb.z - mirror_z) as f64)
                            + ((pb.y - pa.y).abs() as f64) * 0.5
                    })
                    .fold(f64::INFINITY, f64::min);
                sym_err += min_m;
            }
            // Note: for vertical center pairs (Stonekeep/Ashore/Dreamgrove/Enchanted), mirror of (0,y1,0)
            // is (0,y1,0) itself (min_m = 0!), so C2 symmetry naturally accepts them too!

            let quality: f64 = cur.iter().map(|&i| dedup[i].1 as f64).sum::<f64>() / k as f64;
            let y_pen: f64 = cur
                .iter()
                .map(|&i| (dedup[i].0.y - avg_bed_y).abs() as f64)
                .sum::<f64>()
                / k as f64;

            let score = quality * 1.4 - center_err * 8.0 - sym_err * 6.0 - y_pen * 1.2;
            if score > *best_score {
                *best_score = score;
                *best_idxs = cur.clone();
            }
            return;
        }
        for i in start..dedup.len() {
            cur.push(i);
            comb(i + 1, k, dedup, map_cx, map_cz, avg_bed_y, cur, best_score, best_idxs);
            cur.pop();
        }
    }

    comb(0, k, &dedup, map_cx, map_cz, avg_bed_y, &mut cur, &mut best_score, &mut best_idxs);
    best_idxs.into_iter().map(|i| dedup[i].0).collect()
}

fn build_waiting_lobby(
    world: &World,
    cx: i32,
    floor_y: i32,
    cz: i32,
    half_size: i32,
    glass_color: u8,
) {
    let quartz = BlockState::new(block::QUARTZ_BLOCK, 0);
    let sea_lantern = BlockState::new(block::SEA_LANTERN, 0);
    let glass = BlockState::new(block::STAINED_GLASS, glass_color);
    let carpet = BlockState::new(block::CARPET, glass_color);

    for dx in -half_size..=half_size {
        for dz in -half_size..=half_size {
            let x = cx + dx;
            let z = cz + dz;
            let on_edge = dx.abs() == half_size || dz.abs() == half_size;
            let is_corner = dx.abs() == half_size && dz.abs() == half_size;

            world.set_block(
                BlockPos::new(x, floor_y, z),
                if is_corner {
                    sea_lantern
                } else if (dx + dz).rem_euclid(5) == 0 {
                    quartz
                } else {
                    glass
                },
            );

            for y in (floor_y + 1)..=(floor_y + 4) {
                if on_edge {
                    world.set_block(
                        BlockPos::new(x, y, z),
                        if is_corner { sea_lantern } else { glass },
                    );
                } else {
                    world.set_block(BlockPos::new(x, y, z), BlockState::AIR);
                }
            }
        }
    }

    for dx in -2i32..=2 {
        for dz in -2i32..=2 {
            if dx == 0 && dz == 0 {
                world.set_block(BlockPos::new(cx, floor_y, cz), quartz);
            } else if dx.abs() == 2 || dz.abs() == 2 {
                world.set_block(BlockPos::new(cx + dx, floor_y + 1, cz + dz), carpet);
            }
        }
    }
}

fn yaw_toward_f64(from: (f64, f64), to: (f64, f64)) -> f32 {
    let dx = to.0 - from.0;
    let dz = to.1 - from.1;
    let y = ((-dx).atan2(dz).to_degrees()) as f32;
    if y == -0.0 {
        0.0
    } else {
        y
    }
}

fn clean_zero(v: f32) -> f32 {
    if v.abs() < 0.05 {
        0.0
    } else {
        v
    }
}

fn escape_toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{7F}' => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_arena_toml(
    header_comment: &str,
    id: &str,
    display_name: &str,
    mode: &str,
    min_players: usize,
    max_players: usize,
    team_size: usize,
    world_name: &str,
    world_dir: &str,
    void_y: f64,
    waiting_lobby: (f64, f64, f64),
    spectator_spawn: (f64, f64, f64),
    bounds_min: BlockPos,
    bounds_max: BlockPos,
    teams: &[AnalyzedTeam],
    diamond_gens: &[(f64, f64, f64)],
    emerald_gens: &[(f64, f64, f64)],
) -> String {
    let mut out = String::new();
    for line in header_comment.lines() {
        if line.trim_start().starts_with('#') {
            let _ = writeln!(out, "{line}");
        } else {
            let _ = writeln!(out, "# {line}");
        }
    }
    let _ = writeln!(out, "id = \"{}\"", escape_toml_string(id));
    let _ = writeln!(out, "display_name = \"{}\"", escape_toml_string(display_name));
    let _ = writeln!(out, "mode = \"{}\"", escape_toml_string(mode));
    let _ = writeln!(out, "min_players = {min_players}");
    let _ = writeln!(out, "max_players = {max_players}");
    let _ = writeln!(out, "team_size = {team_size}");
    let _ = writeln!(out, "world_name = \"{}\"", escape_toml_string(world_name));
    let _ = writeln!(out, "world_dir = \"{}\"", escape_toml_string(world_dir));
    let _ = writeln!(out, "void_y = {void_y:.1}");
    let _ = writeln!(out);
    let _ = writeln!(out, "[waiting_lobby]");
    let _ = writeln!(out, "x = {:.1}", waiting_lobby.0);
    let _ = writeln!(out, "y = {:.1}", waiting_lobby.1);
    let _ = writeln!(out, "z = {:.1}", waiting_lobby.2);
    let _ = writeln!(out, "yaw = 0.0");
    let _ = writeln!(out, "pitch = 0.0");
    let _ = writeln!(out);
    let _ = writeln!(out, "[spectator_spawn]");
    let _ = writeln!(out, "x = {:.1}", spectator_spawn.0);
    let _ = writeln!(out, "y = {:.1}", spectator_spawn.1);
    let _ = writeln!(out, "z = {:.1}", spectator_spawn.2);
    let _ = writeln!(out, "yaw = 0.0");
    let _ = writeln!(out, "pitch = 20.0");
    let _ = writeln!(out);
    let _ = writeln!(out, "[bounds_min]");
    let _ = writeln!(out, "x = {}", bounds_min.x);
    let _ = writeln!(out, "y = {}", bounds_min.y);
    let _ = writeln!(out, "z = {}", bounds_min.z);
    let _ = writeln!(out);
    let _ = writeln!(out, "[bounds_max]");
    let _ = writeln!(out, "x = {}", bounds_max.x);
    let _ = writeln!(out, "y = {}", bounds_max.y);
    let _ = writeln!(out, "z = {}", bounds_max.z);

    for t in teams {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[teams]]");
        let _ = writeln!(out, "color = \"{}\"", escape_toml_string(t.color));
        let _ = writeln!(
            out,
            "spawn = {{ x = {:.1}, y = {:.1}, z = {:.1}, yaw = {:.1}, pitch = 0.0 }}",
            t.spawn.0,
            t.spawn.1,
            t.spawn.2,
            clean_zero(t.spawn.3)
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
            "forge = {{ x = {:.1}, y = {:.1}, z = {:.1} }}",
            t.forge.0, t.forge.1, t.forge.2
        );
        let _ = writeln!(
            out,
            "shop_npc = {{ x = {:.1}, y = {:.1}, z = {:.1}, yaw = {:.1}, pitch = 0.0 }}",
            t.shop_npc.0,
            t.shop_npc.1,
            t.shop_npc.2,
            clean_zero(t.shop_npc.3)
        );
        let _ = writeln!(
            out,
            "upgrade_npc = {{ x = {:.1}, y = {:.1}, z = {:.1}, yaw = {:.1}, pitch = 0.0 }}",
            t.upgrade_npc.0,
            t.upgrade_npc.1,
            t.upgrade_npc.2,
            clean_zero(t.upgrade_npc.3)
        );
    }

    for &(gx, gy, gz) in diamond_gens {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[diamond_generators]]");
        let _ = writeln!(out, "x = {gx:.1}");
        let _ = writeln!(out, "y = {gy:.1}");
        let _ = writeln!(out, "z = {gz:.1}");
    }

    for &(gx, gy, gz) in emerald_gens {
        let _ = writeln!(out);
        let _ = writeln!(out, "[[emerald_generators]]");
        let _ = writeln!(out, "x = {gx:.1}");
        let _ = writeln!(out, "y = {gy:.1}");
        let _ = writeln!(out, "z = {gz:.1}");
    }

    out
}

/// Helper to build `SOURCES.md` catalog table from imported map reports.
pub fn render_sources_markdown(reports: &[ImportedMapReport]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# a05777MC 起床战争地图与大厅资产来源清单（70+ 张官方实景地图）\n");
    let _ = writeln!(
        out,
        "本目录包含 a05777MC 商业级起床战争服务器所需的 **全部 70 张 Hypixel 1.8.9 实景地图**、自定义太空主题 **Invasion（入侵行动）** 地图，以及 **BedWars 主大厅（bw_lobby）**。\n"
    );
    let _ = writeln!(out, "## 上游开源仓库来源 (`maps/downloaded/`)\n");
    let _ = writeln!(out, "1. **Odsodium/Hypixel-Bedwars-Maps** — <https://github.com/Odsodium/Hypixel-Bedwars-Maps>");
    let _ = writeln!(out, "   - 完整克隆至 `maps/downloaded/hypixel-bedwars-maps/`（含 36 张单人/双人图、30 张 3v3/4v4v4v4 图、4 张 Dreams 4v4/夺旗图，共 **70 张** 1.8.9 `.mca` 世界）。");
    let _ = writeln!(out, "   - 由 `cargo run --release -p a05777mc-world --bin import_hypixel_maps` 全自动几何与对称性分析、精准定位床/出生点/熔炉坑/屏障 NPC 摊位/钻石与绿宝石基座及原版高空等待大厅后输出至 `maps/arenas/<slug>/` 与 `config/bedwars/arenas/*.toml`。\n");
    let _ = writeln!(out, "2. **NetherGamesMC/assets** — <https://github.com/NetherGamesMC/assets> (CC BY 4.0)");
    let _ = writeln!(out, "   - 参考文件：`maps/downloaded/nethergames/LICENSE`、`maps/downloaded/nethergames/arenas.yml`。\n");
    let _ = writeln!(out, "## 已配置可游玩世界目录总览\n");
    let _ = writeln!(out, "- `maps/bw_lobby/` — **起床战争主大厅 (BedWars Main Hub)**：24 区块，22+ 种方块，包含 7 个中文互动 NPC 展台、排行榜大厅与跑酷区。");
    let _ = writeln!(out, "- `maps/arenas/invasion/` — **入侵行动 (Invasion)**：40 区块，19 种方块，4 队太空主题 4v4v4v4 地图。\n");
    let _ = writeln!(out, "## 全部 70 张 Hypixel 实景导入地图清单\n");
    let _ = writeln!(out, "| # | 中文名称 | 英文原名 | 上游路径 | 队伍数 | 区块数 | 方块种类 | 生成配置文件 |");
    let _ = writeln!(out, "|---:|:---|:---|:---|---:|---:|---:|:---|");

    for (idx, r) in reports.iter().enumerate() {
        let cfgs = r.toml_files.join(", ");
        let _ = writeln!(
            out,
            "| {} | {} | {} | `{}` | {} | {} | {} | `{}` |",
            idx + 1,
            r.zh_name,
            r.en_name,
            r.upstream_rel_path,
            r.team_count,
            r.chunk_count,
            r.unique_block_ids,
            cfgs
        );
    }
    out
}

/// Checks unused import warning prevention for `Chunk` if needed in tests.
pub fn _chunk_size_hint(_c: &Chunk) -> usize {
    SECTION_SIZE
}

/// Resolves a validated relative sub-path under `base`, rejecting parent traversal (`..`),
/// absolute/root paths, prefix components, NUL bytes, and empty paths.
pub fn resolve_maps_path(base: &Path, sub: &str) -> Result<PathBuf, AnvilError> {
    if sub.is_empty() || sub.contains('\0') {
        return Err(AnvilError::CorruptRegion(
            "maps relative path must be non-empty and contain no NUL bytes".to_string(),
        ));
    }
    let rel = Path::new(sub);
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(AnvilError::CorruptRegion(format!(
                    "unsafe path traversal component in maps path {sub:?}"
                )));
            }
        }
    }
    Ok(base.join(clean))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_valid_region_files_does_not_wipe_dst_when_src_missing_or_empty() {
        let dir = tempfile::tempdir().unwrap();
        let src_missing = dir.path().join("src_missing");
        let src_empty = dir.path().join("src_empty");
        fs::create_dir_all(src_empty.join("region")).unwrap();

        let dst = dir.path().join("dst");
        fs::create_dir_all(dst.join("region")).unwrap();
        let sentinel = dst.join("region/r.0.0.mca");
        fs::write(&sentinel, vec![0xAAu8; 8192]).unwrap();

        assert!(copy_valid_region_files(&src_missing, &dst).is_err());
        assert!(sentinel.exists(), "dst .mca must not be deleted on missing src");

        assert!(copy_valid_region_files(&src_empty, &dst).is_err());
        assert!(sentinel.exists(), "dst .mca must not be deleted on empty src");
    }

    #[test]
    fn select_team_beds_rejects_outlier_and_center_decorative_beds() {
        let real_coords = [
            (60, 65, 0),
            (-60, 65, 0),
            (0, 65, 60),
            (0, 65, -60),
            (42, 65, 42),
            (-42, 65, 42),
            (42, 65, -42),
            (-42, 65, -42),
        ];
        let mut beds: Vec<DetectedBed> = real_coords
            .iter()
            .map(|&(x, y, z)| DetectedBed {
                foot: BlockPos::new(x, y, z),
                head: BlockPos::new(x, y, z + 1),
            })
            .collect();
        // Add a distant elevated decorative bed AND a center decorative bed
        beds.push(DetectedBed {
            foot: BlockPos::new(260, 125, 240),
            head: BlockPos::new(260, 125, 241),
        });
        beds.push(DetectedBed {
            foot: BlockPos::new(0, 65, 0),
            head: BlockPos::new(0, 65, 1),
        });

        let selected = select_team_beds(&beds, 8);
        assert_eq!(selected.len(), 8);
        let selected_feet: HashSet<BlockPos> = selected.iter().map(|b| b.foot).collect();
        for &(x, y, z) in &real_coords {
            assert!(
                selected_feet.contains(&BlockPos::new(x, y, z)),
                "real team bed at ({x},{y},{z}) was wrongly evicted"
            );
        }
        assert!(!selected_feet.contains(&BlockPos::new(260, 125, 240)));
        assert!(!selected_feet.contains(&BlockPos::new(0, 65, 0)));
    }

    #[test]
    fn render_arena_toml_escapes_strings_into_valid_toml() {
        let team = AnalyzedTeam {
            color: "red",
            spawn: (0.5, 65.0, -50.5, 0.0),
            bed_foot: BlockPos::new(0, 65, -45),
            bed_head: BlockPos::new(0, 65, -44),
            forge: (0.5, 65.0, -54.5),
            shop_npc: (-4.5, 65.0, -49.5, -90.0),
            upgrade_npc: (4.5, 65.0, -49.5, 90.0),
        };
        let toml_str = render_arena_toml(
            "# header\ninjected_line = true",
            "map_\"quoted\"",
            "Map \"Quoted\" \\ Slash\nLine2",
            "solo",
            2,
            8,
            1,
            "arena_test",
            "maps/arenas/test",
            40.0,
            (0.5, 120.0, 0.5),
            (0.5, 100.0, 0.5),
            BlockPos::new(-100, 0, -100),
            BlockPos::new(100, 115, 100),
            &[team],
            &[(30.5, 65.0, 30.5)],
            &[(0.5, 65.0, 0.5)],
        );
        let parsed: toml::Value = toml::from_str(&toml_str).expect("rendered TOML must parse");
        assert_eq!(parsed["id"].as_str(), Some("map_\"quoted\""));
        assert_eq!(
            parsed["display_name"].as_str(),
            Some("Map \"Quoted\" \\ Slash\nLine2")
        );
        assert!(parsed.get("injected_line").is_none());
    }

    #[test]
    fn find_npc_positions_only_clears_carpet_in_selected_booth() {
        let world = World::new(
            "npc_booth_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        // Build solid island floor at y=64
        for x in -12..=12 {
            for z in -2..=16 {
                world.set_block(BlockPos::new(x, 64, z), BlockState::new(block::STONE, 0));
            }
        }
        // Frame: origin (0.5, 0.5), back = +Z, left = +X
        let frame = IslandFrame {
            origin_x: 0.5,
            origin_z: 0.5,
            back_x: 0.0,
            back_z: 1.0,
            left_x: 1.0,
            left_z: 0.0,
            base_y: 65,
            chest_back: Some(4.0),
        };
        let bed = DetectedBed {
            foot: BlockPos::new(0, 65, 0),
            head: BlockPos::new(0, 65, -1),
        };
        let forge = BlockPos::new(0, 65, 10);

        // Ideal left shop booth at x=5, z=6..=7 (size 2, close to ideal_back=7.0 and pl=5.5) with carpet.
        let win_a = BlockPos::new(5, 65, 6);
        let win_b = BlockPos::new(5, 65, 7);
        world.set_block(win_a, BlockState::new(block::CARPET, 14));
        world.set_block(win_b, BlockState::new(block::CARPET, 14));

        // Unselected decoy barrier tile far back/lateral at x=12, z=14 (size 1, lower score) with carpet.
        let decoy = BlockPos::new(12, 65, 14);
        world.set_block(decoy, BlockState::new(block::CARPET, 4));

        let barriers = vec![
            BlockPos::new(win_a.x, 67, win_a.z),
            BlockPos::new(win_b.x, 67, win_b.z),
            BlockPos::new(decoy.x, 67, decoy.z),
        ];

        let mut dirty = false;
        let (_shop, _upgrade, shop_from_barrier, _) =
            find_npc_positions(&world, bed, frame, forge, &barriers, &mut dirty);
        assert!(shop_from_barrier);
        assert!(dirty);
        assert_eq!(
            world.get_block(win_a),
            BlockState::AIR,
            "selected booth carpet must be cleared"
        );
        assert_eq!(
            world.get_block(win_b),
            BlockState::AIR,
            "selected booth carpet must be cleared"
        );
        assert_eq!(
            world.get_block(decoy).block_id(),
            block::CARPET,
            "unselected candidate carpet must NOT be cleared"
        );
    }

    #[test]
    fn resolve_emerald_generators_cauldron_marks_dirty_on_partial_placement() {
        let world = World::new(
            "cauldron_test",
            Arc::new(EmptyGenerator::new()),
            None,
            Difficulty::Normal,
            Dimension::Overworld,
        );
        // Only (-8, 65, -8) is standable (solid below y=66), while (8, 65, 8) is void
        world.set_block(BlockPos::new(-8, 65, -8), BlockState::new(block::STONE, 0));

        let (_gens, dirty) =
            resolve_emerald_generators(&world, "cauldron", &[], &[], 0, 0, 65, 120, 2);
        assert!(
            dirty,
            "partial cauldron EMERALD_BLOCK mutation must set dirty = true"
        );
        assert_eq!(
            world.get_block(BlockPos::new(-8, 65, -8)).block_id(),
            block::EMERALD_BLOCK
        );
    }

    #[test]
    fn resolve_maps_path_rejects_traversal() {
        let base = Path::new("/srv/a05777mc/maps");
        assert!(resolve_maps_path(base, "../etc/passwd").is_err());
        assert!(resolve_maps_path(base, "arenas/../../secret").is_err());
        assert!(resolve_maps_path(base, "/abs/path").is_err());
        assert!(resolve_maps_path(base, "").is_err());
        assert!(resolve_maps_path(base, "arenas\0evil").is_err());
        assert_eq!(
            resolve_maps_path(base, "arenas/lighthouse").unwrap(),
            base.join("arenas/lighthouse")
        );
    }
}
