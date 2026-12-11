//! Auto-generated neighbor-connection block state base IDs and stride calculators
//! across all 27 Mojang epochs (`1.13` / `393` through `26.4+` / `778+`).
//!
//! Do not edit by hand; regenerate via `emit_rust_tables.py`.

use super::{epoch_index, EPOCH_COUNT};

/// Cardinal horizontal facing in Mojang property order (`north=0, south=1, west=2, east=3`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum HorizontalFacing {
    North = 0,
    South = 1,
    West = 2,
    East = 3,
}

/// Wall side connection height (`none=0, low=1, tall=2`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum WallSide {
    None = 0,
    Low = 1,
    Tall = 2,
}

/// Modern chest double-block type (`single=0, left=1, right=2`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum ChestType {
    Single = 0,
    Left = 1,
    Right = 2,
}

/// Stair vertical half (`top=0, bottom=1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum StairHalf {
    Top = 0,
    Bottom = 1,
}

/// Stair corner/straight shape in Mojang property order.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum StairShape {
    Straight = 0,
    InnerLeft = 1,
    InnerRight = 2,
    OuterLeft = 3,
    OuterRight = 4,
}

/// Door half (`upper=0, lower=1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum DoorHalf {
    Upper = 0,
    Lower = 1,
}

/// Door hinge side (`left=0, right=1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum DoorHinge {
    Left = 0,
    Right = 1,
}

/// Bed half (`head=0, foot=1`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum BedPart {
    Head = 0,
    Foot = 1,
}

/// Redstone wire side connection (`up=0, side=1, none=2`).
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum WireConnection {
    Up = 0,
    Side = 1,
    None = 2,
}

/// Verified Mojang property strides for horizontal NESW blocks (`waterlogged=false`).
///
/// Boolean values in Mojang's state ordering are `true => 0, false => 1`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct HorizontalNeswStrides {
    pub base_id: u32,
    pub stride_east: u32,
    pub stride_north: u32,
    pub stride_south: u32,
    pub stride_west: u32,
}

impl HorizontalNeswStrides {
    /// Computes the exact modern wire block state ID for the given NESW connections.
    pub const fn compute(self, north: bool, east: bool, south: bool, west: bool) -> u32 {
        self.base_id
            + (if east { 0 } else { self.stride_east })
            + (if north { 0 } else { self.stride_north })
            + (if south { 0 } else { self.stride_south })
            + (if west { 0 } else { self.stride_west })
    }
}

/// Verified Mojang property strides for cobblestone & mossy cobblestone walls (`waterlogged=false`).
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct WallStrides {
    pub base_id: u32,
    /// `false` for `1.13–1.15.2` (boolean NESW), `true` for `1.16+` (`none/low/tall`).
    pub is_tall_enum: bool,
    pub stride_east: u32,
    pub stride_north: u32,
    pub stride_south: u32,
    pub stride_up: u32,
    pub stride_west: u32,
}

impl WallStrides {
    /// Computes the exact modern wire block state ID for the given wall connections.
    pub const fn compute(
        self,
        north: WallSide,
        east: WallSide,
        south: WallSide,
        west: WallSide,
        up: bool,
    ) -> u32 {
        if self.is_tall_enum {
            self.base_id
                + (east as u32) * self.stride_east
                + (north as u32) * self.stride_north
                + (south as u32) * self.stride_south
                + (if up { 0 } else { self.stride_up })
                + (west as u32) * self.stride_west
        } else {
            let e_idx = if matches!(east, WallSide::None) { 1 } else { 0 };
            let n_idx = if matches!(north, WallSide::None) { 1 } else { 0 };
            let s_idx = if matches!(south, WallSide::None) { 1 } else { 0 };
            let w_idx = if matches!(west, WallSide::None) { 1 } else { 0 };
            self.base_id
                + e_idx * self.stride_east
                + n_idx * self.stride_north
                + s_idx * self.stride_south
                + (if up { 0 } else { self.stride_up })
                + w_idx * self.stride_west
        }
    }
}

const HORIZ_LEGACY: [(u16, u8); 25] = [
    (85, 0), (113, 0), (188, 0), (189, 0), (190, 0), (191, 0), (192, 0), (101, 0), (102, 0), (160, 0), (160, 1), (160, 2), (160, 3), (160, 4), (160, 5), (160, 6), (160, 7), (160, 8), (160, 9), (160, 10), (160, 11), (160, 12), (160, 13), (160, 14), (160, 15)
];

const HORIZ_BASES: [[u16; 25]; EPOCH_COUNT] = [
    [3462, 4498, 7519, 7551, 7583, 7647, 7615, 4181, 4213, 5822, 5854, 5886, 5918, 5950, 5982, 6014, 6046, 6078, 6110, 6142, 6174, 6206, 6238, 6270, 6302],
    [3463, 4499, 7520, 7552, 7584, 7648, 7616, 4182, 4214, 5823, 5855, 5887, 5919, 5951, 5983, 6015, 6047, 6079, 6111, 6143, 6175, 6207, 6239, 6271, 6303],
    [3966, 5002, 8044, 8076, 8108, 8172, 8140, 4685, 4717, 6329, 6361, 6393, 6425, 6457, 6489, 6521, 6553, 6585, 6617, 6649, 6681, 6713, 6745, 6777, 6809],
    [3966, 5002, 8044, 8076, 8108, 8172, 8140, 4685, 4717, 6329, 6361, 6393, 6425, 6457, 6489, 6521, 6553, 6585, 6617, 6649, 6681, 6713, 6745, 6777, 6809],
    [3968, 5018, 8580, 8612, 8644, 8708, 8676, 4699, 4733, 6865, 6897, 6929, 6961, 6993, 7025, 7057, 7089, 7121, 7153, 7185, 7217, 7249, 7281, 7313, 7345],
    [3968, 5022, 8584, 8616, 8648, 8712, 8680, 4699, 4737, 6869, 6901, 6933, 6965, 6997, 7029, 7061, 7093, 7125, 7157, 7189, 7221, 7253, 7285, 7317, 7349],
    [4037, 5219, 8830, 8862, 8894, 8958, 8926, 4768, 4806, 7083, 7115, 7147, 7179, 7211, 7243, 7275, 7307, 7339, 7371, 7403, 7435, 7467, 7499, 7531, 7563],
    [4037, 5219, 8830, 8862, 8894, 8958, 8926, 4768, 4806, 7083, 7115, 7147, 7179, 7211, 7243, 7275, 7307, 7339, 7371, 7403, 7435, 7467, 7499, 7531, 7563],
    [4277, 5605, 9365, 9397, 9429, 9493, 9461, 5074, 5112, 7494, 7526, 7558, 7590, 7622, 7654, 7686, 7718, 7750, 7782, 7814, 7846, 7878, 7910, 7942, 7974],
    [5653, 7045, 11053, 11085, 11117, 11181, 11149, 6514, 6552, 8978, 9010, 9042, 9074, 9106, 9138, 9170, 9202, 9234, 9266, 9298, 9330, 9362, 9394, 9426, 9458],
    [5815, 7271, 11423, 11455, 11487, 11583, 11519, 6740, 6778, 9230, 9262, 9294, 9326, 9358, 9390, 9422, 9454, 9486, 9518, 9550, 9582, 9614, 9646, 9678, 9710],
    [5819, 7275, 11427, 11459, 11491, 11587, 11523, 6744, 6782, 9234, 9266, 9298, 9330, 9362, 9394, 9426, 9458, 9490, 9522, 9554, 9586, 9618, 9650, 9682, 9714],
    [5819, 7275, 11568, 11600, 11632, 11728, 11664, 6744, 6782, 9374, 9406, 9438, 9470, 9502, 9534, 9566, 9598, 9630, 9662, 9694, 9726, 9758, 9790, 9822, 9854],
    [5819, 7275, 11568, 11600, 11632, 11728, 11664, 6743, 6781, 9374, 9406, 9438, 9470, 9502, 9534, 9566, 9598, 9630, 9662, 9694, 9726, 9758, 9790, 9822, 9854],
    [5819, 7275, 11568, 11600, 11632, 11728, 11664, 6743, 6781, 9374, 9406, 9438, 9470, 9502, 9534, 9566, 9598, 9630, 9662, 9694, 9726, 9758, 9790, 9822, 9854],
    [5819, 7275, 11568, 11600, 11632, 11728, 11664, 6743, 6781, 9374, 9406, 9438, 9470, 9502, 9534, 9566, 9598, 9630, 9662, 9694, 9726, 9758, 9790, 9822, 9854],
    [5985, 7505, 11941, 11973, 12005, 12101, 12037, 6973, 7011, 9629, 9661, 9693, 9725, 9757, 9789, 9821, 9853, 9885, 9917, 9949, 9981, 10013, 10045, 10077, 10109],
    [5988, 8049, 12485, 12517, 12549, 12645, 12581, 6976, 7014, 10173, 10205, 10237, 10269, 10301, 10333, 10365, 10397, 10429, 10461, 10493, 10525, 10557, 10589, 10621, 10653],
    [5998, 8059, 12495, 12527, 12559, 12655, 12591, 6986, 7024, 10183, 10215, 10247, 10279, 10311, 10343, 10375, 10407, 10439, 10471, 10503, 10535, 10567, 10599, 10631, 10663],
    [5998, 8059, 12495, 12527, 12559, 12655, 12591, 6986, 7024, 10183, 10215, 10247, 10279, 10311, 10343, 10375, 10407, 10439, 10471, 10503, 10535, 10567, 10599, 10631, 10663],
    [5998, 8059, 12495, 12527, 12559, 12655, 12591, 6986, 7024, 10183, 10215, 10247, 10279, 10311, 10343, 10375, 10407, 10439, 10471, 10503, 10535, 10567, 10599, 10631, 10663],
    [6766, 9136, 13572, 13604, 13636, 13732, 13668, 7759, 8101, 11260, 11292, 11324, 11356, 11388, 11420, 11452, 11484, 11516, 11548, 11580, 11612, 11644, 11676, 11708, 11740],
    [6766, 9136, 13572, 13604, 13636, 13732, 13668, 7759, 8101, 11260, 11292, 11324, 11356, 11388, 11420, 11452, 11484, 11516, 11548, 11580, 11612, 11644, 11676, 11708, 11740],
    [6967, 9337, 13774, 13806, 13838, 13934, 13870, 7960, 8302, 11462, 11494, 11526, 11558, 11590, 11622, 11654, 11686, 11718, 11750, 11782, 11814, 11846, 11878, 11910, 11942],
    [6967, 9337, 13774, 13806, 13838, 13934, 13870, 7960, 8302, 11462, 11494, 11526, 11558, 11590, 11622, 11654, 11686, 11718, 11750, 11782, 11814, 11846, 11878, 11910, 11942],
    [8637, 11071, 15653, 15685, 15717, 15813, 15749, 9694, 10036, 13229, 13261, 13293, 13325, 13357, 13389, 13421, 13453, 13485, 13517, 13549, 13581, 13613, 13645, 13677, 13709],
    [9050, 11484, 16478, 16510, 16542, 16638, 16574, 10107, 10449, 13642, 13674, 13706, 13738, 13770, 13802, 13834, 13866, 13898, 13930, 13962, 13994, 14026, 14058, 14090, 14122],
];

const WALL_BASES: [[u16; 2]; EPOCH_COUNT] = [
    [5139, 5203],
    [5140, 5204],
    [5643, 5707],
    [5643, 5707],
    [5660, 5984],
    [5664, 5988],
    [5866, 6190],
    [5866, 6190],
    [6252, 6576],
    [7692, 8016],
    [7918, 8242],
    [7922, 8246],
    [7922, 8246],
    [7922, 8246],
    [7922, 8246],
    [7922, 8246],
    [8152, 8476],
    [8696, 9020],
    [8706, 9030],
    [8706, 9030],
    [8706, 9030],
    [9783, 10107],
    [9783, 10107],
    [9984, 10308],
    [9984, 10308],
    [11726, 12050],
    [12139, 12463],
];

const DOOR_LEGACY: [u16; 7] = [64, 71, 193, 194, 195, 196, 197];

const DOOR_BASES: [[u16; 7]; EPOCH_COUNT] = [
    [3107, 3303, 7677, 7741, 7805, 7869, 7933],
    [3108, 3304, 7678, 7742, 7806, 7870, 7934],
    [3571, 3807, 8202, 8266, 8330, 8394, 8458],
    [3571, 3807, 8202, 8266, 8330, 8394, 8458],
    [3573, 3809, 8738, 8802, 8866, 8930, 8994],
    [3573, 3809, 8742, 8806, 8870, 8934, 8998],
    [3630, 3876, 8988, 9052, 9116, 9180, 9244],
    [3630, 3876, 8988, 9052, 9116, 9180, 9244],
    [3860, 4114, 9555, 9619, 9683, 9747, 9811],
    [4506, 5488, 11275, 11339, 11403, 11467, 11531],
    [4586, 5648, 11677, 11741, 11805, 11869, 11997],
    [4590, 5652, 11681, 11745, 11809, 11873, 12001],
    [4590, 5652, 11822, 11886, 11950, 12014, 12142],
    [4590, 5652, 11822, 11886, 11950, 12014, 12142],
    [4590, 5652, 11822, 11886, 11950, 12014, 12142],
    [4590, 5652, 11822, 11886, 11950, 12014, 12142],
    [4674, 5816, 12227, 12291, 12355, 12419, 12547],
    [4677, 5819, 12771, 12835, 12899, 12963, 13091],
    [4686, 5828, 12781, 12845, 12909, 12973, 13101],
    [4686, 5828, 12781, 12845, 12909, 12973, 13101],
    [4686, 5828, 12781, 12845, 12909, 12973, 13101],
    [5454, 6596, 13858, 13922, 13986, 14050, 14178],
    [5454, 6596, 13858, 13922, 13986, 14050, 14178],
    [5655, 6797, 14060, 14124, 14188, 14252, 14380],
    [5655, 6797, 14060, 14124, 14188, 14252, 14380],
    [7243, 8465, 15971, 16035, 16099, 16163, 16291],
    [7243, 8465, 16796, 16860, 16924, 16988, 17116],
];

const CHEST_LEGACY: [u16; 2] = [54, 146];

const CHEST_BASES: [[u16; 2]; EPOCH_COUNT] = [
    [1729, 5580],
    [1730, 5581],
    [2033, 6087],
    [2033, 6087],
    [2035, 6623],
    [2035, 6627],
    [2091, 6829],
    [2091, 6829],
    [2289, 7240],
    [2903, 8724],
    [2951, 8976],
    [2955, 8980],
    [2955, 9120],
    [2955, 9120],
    [2955, 9120],
    [2955, 9120],
    [3007, 9375],
    [3010, 9919],
    [3019, 9929],
    [3019, 9929],
    [3019, 9929],
    [3787, 11006],
    [3787, 11006],
    [3988, 11208],
    [3988, 11208],
    [5544, 12975],
    [5544, 13388],
];

const STAIR_LEGACY: [u16; 13] = [53, 67, 108, 109, 114, 128, 134, 135, 136, 156, 163, 164, 180];

const STAIR_BASES: [[u16; 13]; EPOCH_COUNT] = [
    [1649, 3190, 4333, 4413, 4529, 4651, 4885, 4965, 5045, 5701, 6333, 6413, 7178],
    [1650, 3191, 4334, 4414, 4530, 4652, 4886, 4966, 5046, 5702, 6334, 6414, 7179],
    [1953, 3654, 4837, 4917, 5033, 5155, 5389, 5469, 5549, 6208, 6840, 6920, 7685],
    [1953, 3654, 4837, 4917, 5033, 5155, 5389, 5469, 5549, 6208, 6840, 6920, 7685],
    [1955, 3656, 4853, 4933, 5049, 5171, 5405, 5485, 5565, 6744, 7376, 7456, 8221],
    [1955, 3656, 4857, 4937, 5053, 5175, 5409, 5489, 5569, 6748, 7380, 7460, 8225],
    [2011, 3723, 5054, 5134, 5250, 5376, 5611, 5691, 5771, 6950, 7594, 7674, 8471],
    [2011, 3723, 5054, 5134, 5250, 5376, 5611, 5691, 5771, 6950, 7594, 7674, 8471],
    [2209, 3953, 5360, 5440, 5636, 5762, 5997, 6077, 6157, 7361, 8005, 8085, 8962],
    [2823, 4599, 6800, 6880, 7076, 7202, 7437, 7517, 7597, 8845, 9489, 9569, 10606],
    [2871, 4679, 7026, 7106, 7302, 7428, 7663, 7743, 7823, 9097, 9741, 9901, 10938],
    [2875, 4683, 7030, 7110, 7306, 7432, 7667, 7747, 7827, 9101, 9745, 9905, 10942],
    [2875, 4683, 7030, 7110, 7306, 7432, 7667, 7747, 7827, 9241, 9885, 10045, 11083],
    [2875, 4683, 7030, 7110, 7306, 7432, 7667, 7747, 7827, 9241, 9885, 10045, 11083],
    [2875, 4683, 7030, 7110, 7306, 7432, 7667, 7747, 7827, 9241, 9885, 10045, 11083],
    [2875, 4683, 7030, 7110, 7306, 7432, 7667, 7747, 7827, 9241, 9885, 10045, 11083],
    [2927, 4767, 7260, 7340, 7536, 7662, 7897, 7977, 8057, 9496, 10140, 10300, 11418],
    [2930, 4770, 7391, 7471, 8080, 8206, 8441, 8521, 8601, 10040, 10684, 10844, 11962],
    [2939, 4779, 7401, 7481, 8090, 8216, 8451, 8531, 8611, 10050, 10694, 10854, 11972],
    [2939, 4779, 7401, 7481, 8090, 8216, 8451, 8531, 8611, 10050, 10694, 10854, 11972],
    [2939, 4779, 7401, 7481, 8090, 8216, 8451, 8531, 8611, 10050, 10694, 10854, 11972],
    [3707, 5547, 8478, 8558, 9167, 9293, 9528, 9608, 9688, 11127, 11771, 11931, 13049],
    [3707, 5547, 8478, 8558, 9167, 9293, 9528, 9608, 9688, 11127, 11771, 11931, 13049],
    [3908, 5748, 8679, 8759, 9368, 9494, 9729, 9809, 9889, 11329, 11973, 12133, 13251],
    [3908, 5748, 8679, 8759, 9368, 9494, 9729, 9809, 9889, 11329, 11973, 12133, 13251],
    [5464, 7336, 10413, 10493, 11102, 11236, 11471, 11551, 11631, 13096, 13740, 13900, 15098],
    [5464, 7336, 10826, 10906, 11515, 11649, 11884, 11964, 12044, 13509, 14153, 14313, 15923],
];

const FENCE_GATE_LEGACY: [u16; 6] = [107, 183, 184, 185, 186, 187];

const FENCE_GATE_BASES: [[u16; 6]; EPOCH_COUNT] = [
    [4300, 7357, 7389, 7421, 7485, 7453],
    [4301, 7358, 7390, 7422, 7486, 7454],
    [4804, 7882, 7914, 7946, 8010, 7978],
    [4804, 7882, 7914, 7946, 8010, 7978],
    [4820, 8418, 8450, 8482, 8546, 8514],
    [4824, 8422, 8454, 8486, 8550, 8518],
    [5021, 8668, 8700, 8732, 8796, 8764],
    [5021, 8668, 8700, 8732, 8796, 8764],
    [5327, 9171, 9203, 9235, 9299, 9267],
    [6767, 10827, 10859, 10891, 10955, 10923],
    [6993, 11165, 11197, 11229, 11325, 11261],
    [6997, 11169, 11201, 11233, 11329, 11265],
    [6997, 11310, 11342, 11374, 11470, 11406],
    [6997, 11310, 11342, 11374, 11470, 11406],
    [6997, 11310, 11342, 11374, 11470, 11406],
    [6997, 11310, 11342, 11374, 11470, 11406],
    [7227, 11651, 11683, 11715, 11811, 11747],
    [7358, 12195, 12227, 12259, 12355, 12291],
    [7368, 12205, 12237, 12269, 12365, 12301],
    [7368, 12205, 12237, 12269, 12365, 12301],
    [7368, 12205, 12237, 12269, 12365, 12301],
    [8445, 13282, 13314, 13346, 13442, 13378],
    [8445, 13282, 13314, 13346, 13442, 13378],
    [8646, 13484, 13516, 13548, 13644, 13580],
    [8646, 13484, 13516, 13548, 13644, 13580],
    [10380, 15331, 15363, 15395, 15491, 15427],
    [10793, 16156, 16188, 16220, 16316, 16252],
];

const SNOWY_LEGACY: [(u16, u8); 3] = [(2, 0), (3, 2), (110, 0)];

const SNOWY_BASES: [[u16; 3]; EPOCH_COUNT] = [
    [8, 12, 4492],
    [8, 12, 4493],
    [8, 12, 4996],
    [8, 12, 4996],
    [8, 12, 5012],
    [8, 12, 5016],
    [8, 12, 5213],
    [8, 12, 5213],
    [8, 12, 5599],
    [8, 12, 7039],
    [8, 12, 7265],
    [8, 12, 7269],
    [8, 12, 7269],
    [8, 12, 7269],
    [8, 12, 7269],
    [8, 12, 7269],
    [8, 12, 7499],
    [8, 12, 7630],
    [8, 12, 7640],
    [8, 12, 7640],
    [8, 12, 7640],
    [8, 12, 8717],
    [8, 12, 8717],
    [8, 12, 8918],
    [8, 12, 8918],
    [8, 12, 10652],
    [8, 12, 11065],
];

const BED_BASES: [[u16; 16]; EPOCH_COUNT] = [
    [748, 764, 780, 796, 812, 828, 844, 860, 876, 892, 908, 924, 940, 956, 972, 988],
    [748, 764, 780, 796, 812, 828, 844, 860, 876, 892, 908, 924, 940, 956, 972, 988],
    [1048, 1064, 1080, 1096, 1112, 1128, 1144, 1160, 1176, 1192, 1208, 1224, 1240, 1256, 1272, 1288],
    [1048, 1064, 1080, 1096, 1112, 1128, 1144, 1160, 1176, 1192, 1208, 1224, 1240, 1256, 1272, 1288],
    [1049, 1065, 1081, 1097, 1113, 1129, 1145, 1161, 1177, 1193, 1209, 1225, 1241, 1257, 1273, 1289],
    [1049, 1065, 1081, 1097, 1113, 1129, 1145, 1161, 1177, 1193, 1209, 1225, 1241, 1257, 1273, 1289],
    [1081, 1097, 1113, 1129, 1145, 1161, 1177, 1193, 1209, 1225, 1241, 1257, 1273, 1289, 1305, 1321],
    [1081, 1097, 1113, 1129, 1145, 1161, 1177, 1193, 1209, 1225, 1241, 1257, 1273, 1289, 1305, 1321],
    [1279, 1295, 1311, 1327, 1343, 1359, 1375, 1391, 1407, 1423, 1439, 1455, 1471, 1487, 1503, 1519],
    [1637, 1653, 1669, 1685, 1701, 1717, 1733, 1749, 1765, 1781, 1797, 1813, 1829, 1845, 1861, 1877],
    [1684, 1700, 1716, 1732, 1748, 1764, 1780, 1796, 1812, 1828, 1844, 1860, 1876, 1892, 1908, 1924],
    [1688, 1704, 1720, 1736, 1752, 1768, 1784, 1800, 1816, 1832, 1848, 1864, 1880, 1896, 1912, 1928],
    [1688, 1704, 1720, 1736, 1752, 1768, 1784, 1800, 1816, 1832, 1848, 1864, 1880, 1896, 1912, 1928],
    [1688, 1704, 1720, 1736, 1752, 1768, 1784, 1800, 1816, 1832, 1848, 1864, 1880, 1896, 1912, 1928],
    [1688, 1704, 1720, 1736, 1752, 1768, 1784, 1800, 1816, 1832, 1848, 1864, 1880, 1896, 1912, 1928],
    [1688, 1704, 1720, 1736, 1752, 1768, 1784, 1800, 1816, 1832, 1848, 1864, 1880, 1896, 1912, 1928],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1731, 1747, 1763, 1779, 1795, 1811, 1827, 1843, 1859, 1875, 1891, 1907, 1923, 1939, 1955, 1971],
    [1931, 1947, 1963, 1979, 1995, 2011, 2027, 2043, 2059, 2075, 2091, 2107, 2123, 2139, 2155, 2171],
    [1931, 1947, 1963, 1979, 1995, 2011, 2027, 2043, 2059, 2075, 2091, 2107, 2123, 2139, 2155, 2171],
    [2030, 2046, 2062, 2078, 2094, 2110, 2126, 2142, 2158, 2174, 2190, 2206, 2222, 2238, 2254, 2270],
    [2030, 2046, 2062, 2078, 2094, 2110, 2126, 2142, 2158, 2174, 2190, 2206, 2222, 2238, 2254, 2270],
];

const VINE_BASES: [u16; EPOCH_COUNT] = [4268, 4269, 4772, 4772, 4788, 4792, 4861, 4861, 5167, 6607, 6833, 6837, 6837, 6837, 6837, 6837, 7067, 7070, 7080, 7080, 7080, 8157, 8157, 8358, 8358, 10092, 10505];
const REDSTONE_WIRE_BASES: [u16; EPOCH_COUNT] = [1752, 1753, 2056, 2056, 2058, 2058, 2114, 2114, 2312, 2926, 2974, 2978, 2978, 2978, 2978, 2978, 3030, 3033, 3042, 3042, 3042, 3810, 3810, 4011, 4011, 5567, 5567];
const TRIPWIRE_BASES: [u16; EPOCH_COUNT] = [4755, 4756, 5259, 5259, 5275, 5279, 5481, 5481, 5867, 7307, 7533, 7537, 7537, 7537, 7537, 7537, 7767, 8311, 8321, 8321, 8321, 9398, 9398, 9599, 9599, 11341, 11754];
const FIRE_BASES: [u16; EPOCH_COUNT] = [1135, 1136, 1439, 1439, 1440, 1440, 1496, 1496, 1694, 2308, 2356, 2360, 2360, 2360, 2360, 2360, 2403, 2403, 2406, 2406, 2406, 3174, 3174, 3375, 3375, 4931, 4931];

const fn horiz_index(block_id: u16, meta: u8) -> Option<usize> {
    match block_id {
        85 => Some(0),
        113 => Some(1),
        188 => Some(2),
        189 => Some(3),
        190 => Some(4),
        191 => Some(5),
        192 => Some(6),
        101 => Some(7),
        102 => Some(8),
        160 => Some(9 + ((meta & 0x0F) as usize)),
        _ => None,
    }
}

const fn door_index(block_id: u16) -> Option<usize> {
    match block_id {
        64 => Some(0),
        71 => Some(1),
        193 => Some(2),
        194 => Some(3),
        195 => Some(4),
        196 => Some(5),
        197 => Some(6),
        _ => None,
    }
}

const fn chest_index(block_id: u16) -> Option<usize> {
    match block_id {
        54 => Some(0),
        146 => Some(1),
        _ => None,
    }
}

const fn stair_index(block_id: u16) -> Option<usize> {
    match block_id {
        53 => Some(0),
        67 => Some(1),
        108 => Some(2),
        109 => Some(3),
        114 => Some(4),
        128 => Some(5),
        134 => Some(6),
        135 => Some(7),
        136 => Some(8),
        156 => Some(9),
        163 => Some(10),
        164 => Some(11),
        180 => Some(12),
        _ => None,
    }
}

const fn fence_gate_index(block_id: u16) -> Option<usize> {
    match block_id {
        107 => Some(0),
        183 => Some(1),
        184 => Some(2),
        185 => Some(3),
        186 => Some(4),
        187 => Some(5),
        _ => None,
    }
}

const fn snowy_index(block_id: u16, meta: u8) -> Option<usize> {
    match (block_id, meta & 0x0F) {
        (2, _) => Some(0),
        (3, 2) => Some(1),
        (110, _) => Some(2),
        _ => None,
    }
}

/// Returns the verified NESW connection strides for fences, iron bars, and glass panes.
pub const fn horizontal_nesw_strides(
    protocol: i32,
    block_id: u16,
    meta: u8,
) -> Option<HorizontalNeswStrides> {
    let Some(idx) = horiz_index(block_id, meta) else {
        return None;
    };
    let ep = epoch_index(protocol);
    Some(HorizontalNeswStrides {
        base_id: HORIZ_BASES[ep][idx] as u32,
        stride_east: 16,
        stride_north: 8,
        stride_south: 4,
        stride_west: 1,
    })
}

/// Computes the exact modern block state ID for a connected fence, iron bars, or glass pane.
pub const fn horizontal_nesw_state(
    protocol: i32,
    block_id: u16,
    meta: u8,
    north: bool,
    east: bool,
    south: bool,
    west: bool,
) -> Option<u32> {
    let Some(s) = horizontal_nesw_strides(protocol, block_id, meta) else {
        return None;
    };
    Some(s.compute(north, east, south, west))
}

/// Returns the verified wall connection strides (`meta == 1` = mossy, else cobblestone).
pub const fn wall_strides(protocol: i32, meta: u8) -> WallStrides {
    let ep = epoch_index(protocol);
    let idx = if (meta & 0x0F) == 1 { 1 } else { 0 };
    let is_tall = ep >= 4; // 1.16+ (protocol >= 735)
    if is_tall {
        WallStrides {
            base_id: WALL_BASES[ep][idx] as u32,
            is_tall_enum: true,
            stride_east: 108,
            stride_north: 36,
            stride_south: 12,
            stride_up: 6,
            stride_west: 1,
        }
    } else {
        WallStrides {
            base_id: WALL_BASES[ep][idx] as u32,
            is_tall_enum: false,
            stride_east: 32,
            stride_north: 16,
            stride_south: 8,
            stride_up: 4,
            stride_west: 1,
        }
    }
}

/// Computes the exact modern wire block state ID for a cobblestone or mossy cobblestone wall.
pub const fn wall_state(
    protocol: i32,
    meta: u8,
    north: WallSide,
    east: WallSide,
    south: WallSide,
    west: WallSide,
    up: bool,
) -> u32 {
    wall_strides(protocol, meta).compute(north, east, south, west, up)
}

/// Computes the exact modern wire block state ID for any 1.8.9 door (`64, 71, 193..=197`).
pub const fn door_state(
    protocol: i32,
    block_id: u16,
    facing: HorizontalFacing,
    half: DoorHalf,
    hinge: DoorHinge,
    open: bool,
    powered: bool,
) -> Option<u32> {
    let Some(idx) = door_index(block_id) else {
        return None;
    };
    let ep = epoch_index(protocol);
    let base = DOOR_BASES[ep][idx] as u32;
    Some(
        base + (facing as u32) * 16
            + (half as u32) * 8
            + (hinge as u32) * 4
            + (if open { 0 } else { 2 })
            + (if powered { 0 } else { 1 }),
    )
}

/// Computes the exact modern wire block state ID for a chest (`54`) or trapped chest (`146`).
pub const fn chest_state(
    protocol: i32,
    block_id: u16,
    facing: HorizontalFacing,
    chest_type: ChestType,
) -> Option<u32> {
    let Some(idx) = chest_index(block_id) else {
        return None;
    };
    let ep = epoch_index(protocol);
    let base = CHEST_BASES[ep][idx] as u32;
    Some(base + (facing as u32) * 6 + (chest_type as u32) * 2)
}

/// Computes the exact modern wire block state ID for any 1.8.9 stairs block.
pub const fn stair_state(
    protocol: i32,
    block_id: u16,
    facing: HorizontalFacing,
    half: StairHalf,
    shape: StairShape,
) -> Option<u32> {
    let Some(idx) = stair_index(block_id) else {
        return None;
    };
    let ep = epoch_index(protocol);
    let base = STAIR_BASES[ep][idx] as u32;
    Some(base + (facing as u32) * 20 + (half as u32) * 10 + (shape as u32) * 2)
}

/// Computes the exact modern wire block state ID for any 1.8.9 fence gate (`107, 183..=187`).
pub const fn fence_gate_state(
    protocol: i32,
    block_id: u16,
    facing: HorizontalFacing,
    in_wall: bool,
    open: bool,
    powered: bool,
) -> Option<u32> {
    let Some(idx) = fence_gate_index(block_id) else {
        return None;
    };
    let ep = epoch_index(protocol);
    let base = FENCE_GATE_BASES[ep][idx] as u32;
    Some(
        base + (facing as u32) * 8
            + (if in_wall { 0 } else { 4 })
            + (if open { 0 } else { 2 })
            + (if powered { 0 } else { 1 }),
    )
}

/// Computes the exact modern wire block state ID for a bed of wool `color` (`0..=15`; `14` = red).
pub const fn bed_state(
    protocol: i32,
    color: u8,
    facing: HorizontalFacing,
    occupied: bool,
    part: BedPart,
) -> u32 {
    let ep = epoch_index(protocol);
    let base = BED_BASES[ep][(color & 0x0F) as usize] as u32;
    base + (facing as u32) * 4 + (if occupied { 0 } else { 2 }) + (part as u32)
}

/// Computes the exact modern wire block state ID for a vine (`106`).
pub const fn vine_state(
    protocol: i32,
    north: bool,
    east: bool,
    south: bool,
    west: bool,
    up: bool,
) -> u32 {
    let ep = epoch_index(protocol);
    let base = VINE_BASES[ep] as u32;
    base + (if east { 0 } else { 16 })
        + (if north { 0 } else { 8 })
        + (if south { 0 } else { 4 })
        + (if up { 0 } else { 2 })
        + (if west { 0 } else { 1 })
}

/// Computes the exact modern wire block state ID for `grass_block`, `podzol`, or `mycelium`.
pub const fn snowy_state(protocol: i32, block_id: u16, meta: u8, snowy: bool) -> Option<u32> {
    let Some(idx) = snowy_index(block_id, meta) else {
        return None;
    };
    let ep = epoch_index(protocol);
    let base = SNOWY_BASES[ep][idx] as u32;
    Some(base + (if snowy { 0 } else { 1 }))
}

/// Computes the exact modern wire block state ID for `fire` (`51`).
pub const fn fire_state(
    protocol: i32,
    age: u8,
    north: bool,
    east: bool,
    south: bool,
    west: bool,
    up: bool,
) -> u32 {
    let ep = epoch_index(protocol);
    let base = FIRE_BASES[ep] as u32;
    base + ((age & 0x0F) as u32) * 32
        + (if east { 0 } else { 16 })
        + (if north { 0 } else { 8 })
        + (if south { 0 } else { 4 })
        + (if up { 0 } else { 2 })
        + (if west { 0 } else { 1 })
}

/// Computes the exact modern wire block state ID for `tripwire` (`132`).
#[allow(clippy::too_many_arguments)]
pub const fn tripwire_state(
    protocol: i32,
    attached: bool,
    disarmed: bool,
    north: bool,
    east: bool,
    south: bool,
    west: bool,
    powered: bool,
) -> u32 {
    let ep = epoch_index(protocol);
    let base = TRIPWIRE_BASES[ep] as u32;
    base + (if attached { 0 } else { 64 })
        + (if disarmed { 0 } else { 32 })
        + (if east { 0 } else { 16 })
        + (if north { 0 } else { 8 })
        + (if powered { 0 } else { 4 })
        + (if south { 0 } else { 2 })
        + (if west { 0 } else { 1 })
}

/// Computes the exact modern wire block state ID for `redstone_wire` (`55`).
pub const fn redstone_wire_state(
    protocol: i32,
    north: WireConnection,
    east: WireConnection,
    south: WireConnection,
    west: WireConnection,
    power: u8,
) -> u32 {
    let ep = epoch_index(protocol);
    let base = REDSTONE_WIRE_BASES[ep] as u32;
    base + (east as u32) * 432
        + (north as u32) * 144
        + ((power & 0x0F) as u32) * 9
        + (south as u32) * 3
        + (west as u32)
}

/// Reverse-decodes any connected/snowy/waterlogged modern block state covered by the
/// neighbor-connection tables back into its canonical 1.8.9 `(id << 4) | meta` raw value.
pub(crate) const fn reverse_connected_block_state(ep: usize, wire_id: u32) -> Option<u16> {
    // 1. Horizontal NESW (fences, iron bars, glass panes: 32 states per block, waterlogged stride=2)
    let mut i = 0;
    while i < 25 {
        let base = HORIZ_BASES[ep][i] as u32;
        // Properties order: east(16), north(8), south(4), waterlogged(2), west(1)
        let start = base.saturating_sub(2);
        if wire_id >= start && wire_id < start + 32 {
            let (bid, meta) = HORIZ_LEGACY[i];
            return Some((bid << 4) | (meta as u16));
        }
        i += 1;
    }
    // 2. Walls (64 states for 1.13-1.15.2 with wl_stride=2, 324 states for 1.16+ with wl_stride=3)
    let wall_span: u32 = if ep >= 4 { 324 } else { 64 };
    let wall_wl_off: u32 = if ep >= 4 { 3 } else { 2 };
    let mut i = 0;
    while i < 2 {
        let base = WALL_BASES[ep][i] as u32;
        let start = base.saturating_sub(wall_wl_off);
        if wire_id >= start && wire_id < start + wall_span {
            return Some((139 << 4) | (i as u16));
        }
        i += 1;
    }
    // 3. Doors (64 states per door)
    let mut i = 0;
    while i < 7 {
        let base = DOOR_BASES[ep][i] as u32;
        if wire_id >= base && wire_id < base + 64 {
            let off = wire_id - base;
            let facing_idx = (off / 16) as u8; // 0=N,1=S,2=W,3=E
            let is_lower = ((off / 8) & 1) == 1;
            let hinge_right = ((off / 4) & 1) == 1;
            let is_open = ((off / 2) & 1) == 0;
            let is_powered = (off & 1) == 0;
            let meta = if is_lower {
                let dir_meta = match facing_idx {
                    3 => 0, // east
                    1 => 1, // south
                    2 => 2, // west
                    _ => 3, // north
                };
                dir_meta | (if is_open { 4 } else { 0 })
            } else {
                8 | (if hinge_right { 1 } else { 0 }) | (if is_powered { 2 } else { 0 })
            };
            return Some((DOOR_LEGACY[i] << 4) | (meta as u16));
        }
        i += 1;
    }
    // 4. Chests (24 states per chest; waterlogged=true is at base-1)
    let mut i = 0;
    while i < 2 {
        let base = CHEST_BASES[ep][i] as u32;
        let start = base.saturating_sub(1);
        if wire_id >= start && wire_id < start + 24 {
            let off = wire_id - start;
            let facing_idx = (off / 6) as u8; // 0=N,1=S,2=W,3=E
            let meta = 2 + facing_idx;
            return Some((CHEST_LEGACY[i] << 4) | (meta as u16));
        }
        i += 1;
    }
    // 5. Stairs (80 states per stair; waterlogged=true is at base-1)
    let mut i = 0;
    while i < 13 {
        let base = STAIR_BASES[ep][i] as u32;
        let start = base.saturating_sub(1);
        if wire_id >= start && wire_id < start + 80 {
            let off = wire_id - start;
            let facing_idx = (off / 20) as u8; // 0=N,1=S,2=W,3=E
            let is_top = ((off / 10) & 1) == 0;
            let dir_meta = match facing_idx {
                3 => 0, // east
                2 => 1, // west
                1 => 2, // south
                _ => 3, // north
            };
            let meta = dir_meta | (if is_top { 4 } else { 0 });
            return Some((STAIR_LEGACY[i] << 4) | (meta as u16));
        }
        i += 1;
    }
    // 6. Fence gates (32 states per gate)
    let mut i = 0;
    while i < 6 {
        let base = FENCE_GATE_BASES[ep][i] as u32;
        if wire_id >= base && wire_id < base + 32 {
            let off = wire_id - base;
            let facing_idx = (off / 8) as u8; // 0=N,1=S,2=W,3=E
            let is_open = ((off / 2) & 1) == 0;
            let is_powered = (off & 1) == 0;
            let dir_meta = match facing_idx {
                1 => 0, // south
                2 => 1, // west
                0 => 2, // north
                _ => 3, // east
            };
            let meta = dir_meta
                | (if is_open { 4 } else { 0 })
                | (if is_powered { 8 } else { 0 });
            return Some((FENCE_GATE_LEGACY[i] << 4) | (meta as u16));
        }
        i += 1;
    }
    // 7. Snowy blocks (grass_block, podzol, mycelium)
    let mut i = 0;
    while i < 3 {
        let base = SNOWY_BASES[ep][i] as u32;
        if wire_id >= base && wire_id < base + 2 {
            let (bid, meta) = SNOWY_LEGACY[i];
            return Some((bid << 4) | (meta as u16));
        }
        i += 1;
    }
    // 8. Colored beds (16 states each) -> canonical 1.8.9 red_bed (26)
    let mut i = 0;
    while i < 16 {
        let base = BED_BASES[ep][i] as u32;
        if wire_id >= base && wire_id < base + 16 {
            let off = wire_id - base;
            let facing_idx = (off / 4) as u8;
            let occupied = ((off / 2) & 1) == 0;
            let is_head = (off & 1) == 0;
            let dir_meta = match facing_idx {
                1 => 0, // south
                2 => 1, // west
                0 => 2, // north
                _ => 3, // east
            };
            let meta = dir_meta
                | (if occupied { 4 } else { 0 })
                | (if is_head { 8 } else { 0 });
            return Some((26 << 4) | (meta as u16));
        }
        i += 1;
    }
    // 9. Vine (32 states)
    let vbase = VINE_BASES[ep] as u32;
    if wire_id >= vbase && wire_id < vbase + 32 {
        let off = wire_id - vbase;
        let east = (off / 16) == 0;
        let north = ((off / 8) & 1) == 0;
        let south = ((off / 4) & 1) == 0;
        let west = (off & 1) == 0;
        let meta = (if south { 1 } else { 0 })
            | (if west { 2 } else { 0 })
            | (if north { 4 } else { 0 })
            | (if east { 8 } else { 0 });
        return Some((106 << 4) | meta);
    }
    // 10. Redstone wire (1296 states)
    let rbase = REDSTONE_WIRE_BASES[ep] as u32;
    if wire_id >= rbase && wire_id < rbase + 1296 {
        let off = wire_id - rbase;
        let power = ((off / 9) % 16) as u16;
        return Some((55 << 4) | power);
    }
    // 11. Tripwire (128 states)
    let tbase = TRIPWIRE_BASES[ep] as u32;
    if wire_id >= tbase && wire_id < tbase + 128 {
        let off = wire_id - tbase;
        let attached = (off / 64) == 0;
        let disarmed = ((off / 32) & 1) == 0;
        let powered = ((off / 4) & 1) == 0;
        let meta = (if powered { 1 } else { 0 })
            | (if attached { 4 } else { 0 })
            | (if disarmed { 8 } else { 0 });
        return Some((132 << 4) | meta);
    }
    // 12. Fire (512 states)
    let fbase = FIRE_BASES[ep] as u32;
    if wire_id >= fbase && wire_id < fbase + 512 {
        let age = ((wire_id - fbase) / 32) as u16;
        return Some((51 << 4) | (age & 0x0F));
    }
    None
}
