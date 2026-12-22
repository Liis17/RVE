//! Host ABI for scatter compute shaders.
use super::{CANDIDATE_BUDGET, Instance};
pub const MAX_TILES: u32 = 65_536;
pub const LOCAL_SIZE: u32 = 64;
/// Consecutive tile cells counted and emitted by one workgroup lane.
pub const LANE_CELLS: u32 = 16;
/// Tiles per dispatch row; one workgroup handles one tile.
pub const DISPATCH_ROW: u32 = 1024;
pub const CANDIDATE_BYTES: usize = CANDIDATE_BUDGET as usize * size_of::<Instance>();
pub const TILE_BYTES: usize = MAX_TILES as usize * size_of::<TileGpu>();
pub const RANGE_BYTES: usize = MAX_TILES as usize * 16;
/// Set 0: map, heights, sampler, tiles, types, ranges, candidates, counters.
pub const STORAGE_BINDINGS: [u32; 5] = [3, 4, 5, 6, 7];
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TileGpu {
    pub coord: [i32; 2],
    pub index: u32,
    pub layer: u32,
    pub base: i32,
    pub padding: [u32; 3],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeGpu {
    /// density, minimum scale, maximum scale, max distance
    pub density_scale_distance: [f32; 4],
    /// enabled, random yaw, reserved, reserved
    pub flags: [u32; 4],
}
impl From<&super::FoliageType> for TypeGpu {
    fn from(t: &super::FoliageType) -> Self {
        Self {
            density_scale_distance: [t.density, t.scale[0], t.scale[1], t.max_distance],
            flags: [u32::from(t.kind.is_some()), u32::from(t.random_yaw), 0, 0],
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PushConstants {
    pub origin_cell: [f32; 4],
    pub eye_step: [f32; 4],
    pub counts: [u32; 4],
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::offset_of;
    #[test]
    fn scatter_buffer_budgets() {
        assert_eq!(CANDIDATE_BYTES, 32 * 1024 * 1024);
        assert_eq!(TILE_BYTES, 2 * 1024 * 1024);
        assert_eq!(RANGE_BYTES, 1024 * 1024);
        assert_eq!(256 * size_of::<TypeGpu>(), 8192);
    }
    #[test]
    fn scatter_host_layout() {
        assert_eq!(size_of::<TileGpu>(), 32);
        assert_eq!(offset_of!(TileGpu, index), 8);
        assert_eq!(offset_of!(TileGpu, layer), 12);
        assert_eq!(offset_of!(TileGpu, base), 16);
        assert_eq!(size_of::<TypeGpu>(), 32);
        assert_eq!(offset_of!(TypeGpu, flags), 16);
        assert_eq!(size_of::<PushConstants>(), 48);
        assert_eq!(offset_of!(PushConstants, eye_step), 16);
        assert_eq!(offset_of!(PushConstants, counts), 32);
    }
    #[test]
    fn shader_constants_and_bindings_match_host() {
        let shared = include_str!("../../shaders/foliage_scatter.glsl");
        for (name, value) in [
            ("FOLIAGE_BUDGET", CANDIDATE_BUDGET),
            ("FOLIAGE_MAX_TILES", MAX_TILES),
            ("FOLIAGE_LOCAL_SIZE", LOCAL_SIZE),
            ("FOLIAGE_LANE_CELLS", LANE_CELLS),
            ("FOLIAGE_DISPATCH_ROW", DISPATCH_ROW),
            ("FOLIAGE_TILE_CELLS", super::super::TILE_CELLS as u32),
        ] {
            assert!(shared.contains(&format!("const uint {name} = {value}u;")));
        }
        for shader in [
            include_str!("../../shaders/foliage_count.comp"),
            include_str!("../../shaders/foliage_emit.comp"),
        ] {
            assert!(shader.contains(&format!("layout(local_size_x={LOCAL_SIZE}) in;")));
        }
        assert_eq!(
            (LOCAL_SIZE * LANE_CELLS) as usize,
            super::super::TILE_CELLS * super::super::TILE_CELLS
        );
        for binding in STORAGE_BINDINGS {
            assert!(shared.contains(&format!("layout(set=0,binding={binding},std430)")));
        }
    }
    #[test]
    fn prefix_extreme_counts() {
        let p = super::super::candidate_prefix(
            &vec![CANDIDATE_BUDGET; MAX_TILES as usize],
            CANDIDATE_BUDGET,
        );
        assert_eq!(p.total, CANDIDATE_BUDGET);
        assert_eq!(p.dropped, u32::MAX);
        assert!(p.truncated);
        assert_eq!(p.counts[0], CANDIDATE_BUDGET);
        assert!(p.counts[1..].iter().all(|&n| n == 0));
    }
}
