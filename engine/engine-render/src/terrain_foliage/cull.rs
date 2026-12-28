//! CPU preparation and byte layout for foliage pass lists and indirect draws.
use super::{FoliageType, LIST_BUDGET, Pass, PassRange, Tile};

pub const TYPE_COUNT: usize = 256;
/// Ranges of far lists follow the near ranges of all passes.
pub const FAR_RANGE: usize = MAX_PASSES * TYPE_COUNT;
pub const RANGE_COUNT: usize = 2 * FAR_RANGE;
pub const INDEX_BYTES: usize = size_of::<u32>();
pub const ARENA_BYTES: usize = LIST_BUDGET as usize * INDEX_BYTES;
pub const INDIRECT_BYTES: usize = 20;

/// Vulkan's five-word DrawIndexedIndirectCommand layout. All parts of a type
/// start at instance zero; the arena range offset is supplied in draw push constants.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndirectCommand {
    pub index_count: u32,
    pub instance_count: u32,
    pub first_index: u32,
    pub vertex_offset: i32,
    pub first_instance: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Part {
    pub index_count: u32,
    pub first_index: u32,
    pub vertex_offset: i32,
}

/// Parts are packed by ascending type id inside every pass; entry `TYPE_COUNT + id` holds the
/// billboard of a type. Empty entries have no command. Callers without resolved mesh parts supply one placeholder part.
pub fn indirect_index(pass: usize, entry: usize, part: usize, parts: &[Vec<Part>]) -> usize {
    assert_eq!(parts.len(), 2 * TYPE_COUNT);
    assert!(part < parts[entry].len());
    pass * parts.iter().map(Vec::len).sum::<usize>()
        + parts[..entry].iter().map(Vec::len).sum::<usize>()
        + part
}

pub fn indirect_commands(
    pass_count: usize,
    ranges: &[PassRange],
    parts: &[Vec<Part>],
) -> Vec<IndirectCommand> {
    assert_eq!(parts.len(), 2 * TYPE_COUNT);
    let mut commands =
        vec![IndirectCommand::default(); pass_count * parts.iter().map(Vec::len).sum::<usize>()];
    for range in ranges {
        assert!((range.pass as usize) < pass_count);
        assert!(range.offset <= LIST_BUDGET && range.count <= LIST_BUDGET - range.offset);
        let entry = usize::from(range.far) * TYPE_COUNT + usize::from(range.type_id);
        for (part_index, part) in parts[entry].iter().enumerate() {
            commands[indirect_index(range.pass as usize, entry, part_index, parts)] =
                IndirectCommand {
                    index_count: part.index_count,
                    instance_count: range.count,
                    first_index: part.first_index,
                    vertex_offset: part.vertex_offset,
                    first_instance: 0,
                };
        }
    }
    commands
}

/// Indices retain scatter tile order within each pass. The offsets array has a
/// terminal sentinel, including for an empty pass, so its adjacent entries give
/// the exact range without overreading the packed indices.
#[derive(Debug, PartialEq, Eq)]
pub struct PassTiles {
    pub offsets: Vec<u32>,
    pub indices: Vec<u32>,
}

pub fn select_pass_tiles(tiles: &[Tile], types: &[FoliageType], passes: &[Pass]) -> PassTiles {
    let mut caster_mask = [0u64; 4];
    for ty in types.iter().filter(|ty| ty.casts_shadow) {
        caster_mask[ty.id as usize / 64] |= 1u64 << (ty.id % 64);
    }
    let bounds: Vec<_> = tiles
        .iter()
        .map(|tile| {
            let center: [f32; 3] =
                std::array::from_fn(|i| (tile.bounds[0][i] + tile.bounds[1][i]) * 0.5);
            let radius = (0..3)
                .map(|i| ((tile.bounds[1][i] - tile.bounds[0][i]) * 0.5).powi(2))
                .sum::<f32>()
                .sqrt();
            let caster = (0..4).any(|i| tile.types[i] & caster_mask[i] != 0);
            (center, radius, caster)
        })
        .collect();
    let mut result = PassTiles {
        offsets: Vec::with_capacity(passes.len() + 1),
        indices: Vec::with_capacity(tiles.len() * passes.len()),
    };
    result.offsets.push(0);
    for &pass in passes {
        let frustum = crate::Frustum::from_view_projection(pass.view_projection);
        for (index, &(center, radius, caster)) in bounds.iter().enumerate() {
            if (!pass.shadow || caster)
                && frustum.intersects_sphere(center, radius)
                && pass.light.is_none_or(|(position, range)| {
                    (0..3)
                        .map(|i| (center[i] - position[i]).powi(2))
                        .sum::<f32>()
                        <= (range + radius).powi(2)
                })
            {
                result.indices.push(index as u32);
            }
        }
        result.offsets.push(result.indices.len() as u32);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_lists_preserve_sequential_order_and_indirect() {
        // Fixed mixed types, 67 tiles (unevenly partitioned over 64 blocks),
        // 97 candidates per tile (an incomplete final shared-memory batch).
        let candidates: Vec<u32> = (0..67 * 97).collect();
        let mut parts = vec![Vec::new(); 2 * TYPE_COUNT];
        parts[2] = vec![Part {
            index_count: 12,
            ..Part::default()
        }];
        parts[7] = vec![
            Part {
                index_count: 36,
                ..Part::default()
            };
            2
        ];
        for budget in [0, 1, 63, 64, 65, 4000, 20000] {
            let mut sequential = Vec::new();
            let mut blocked = Vec::new();
            let mut old_ranges = Vec::new();
            let mut new_ranges = Vec::new();
            for pass in 0..3 {
                for type_id in [2, 7] {
                    let visible = |index: u32| {
                        (if index.is_multiple_of(3) { 7 } else { 2 }) == type_id
                            && (pass != 2 || index % 19 < 4)
                    };
                    let old_offset = sequential.len() as u32;
                    sequential.extend(
                        candidates
                            .iter()
                            .copied()
                            .filter(|&i| visible(i))
                            .take(budget - old_offset as usize),
                    );
                    let offset = blocked.len() as u32;
                    let blocks: Vec<Vec<u32>> = (0..64)
                        .map(|block| {
                            candidates[(67 * block / 64) * 97..(67 * (block + 1) / 64) * 97]
                                .iter()
                                .copied()
                                .filter(|&i| visible(i))
                                .collect()
                        })
                        .collect();
                    let mut prefix = offset as usize;
                    for block in blocks {
                        let admitted = block.len().min(budget - prefix);
                        blocked.extend_from_slice(&block[..admitted]);
                        prefix += admitted;
                    }
                    old_ranges.push(PassRange {
                        pass,
                        far: false,
                        type_id,
                        offset: old_offset,
                        count: sequential.len() as u32 - old_offset,
                    });
                    new_ranges.push(PassRange {
                        pass,
                        far: false,
                        type_id,
                        offset,
                        count: blocked.len() as u32 - offset,
                    });
                }
            }
            assert_eq!(blocked, sequential);
            assert_eq!(new_ranges, old_ranges);
            assert_eq!(
                indirect_commands(3, &new_ranges, &parts),
                indirect_commands(3, &old_ranges, &parts)
            );
        }
    }

    #[test]
    fn prepared_tile_bounds_match_per_tile_reference() {
        use super::super::{tests::ty, tile_visible};
        let mut types = [ty(2), ty(200)];
        types[0].casts_shadow = false;
        let tiles: Vec<_> = (0..513)
            .map(|i| {
                let x = (i % 31) as f32 - 15.;
                let mut mask = [0; 4];
                let id = if i % 2 == 0 { 2 } else { 200 };
                mask[id / 64] = 1u64 << (id % 64);
                Tile {
                    coord: [i, 0],
                    index: 0,
                    types: mask,
                    bounds: [[x, 0., 0.], [x + 1., 2., 1.]],
                    distance_squared: 0.,
                }
            })
            .collect();
        let main = Pass {
            view_projection: [[f32::NAN; 4]; 4],
            shadow: false,
            light: None,
        };
        let passes = [
            main,
            Pass {
                shadow: true,
                ..main
            },
            Pass {
                light: Some(([0.; 3], 4.)),
                ..main
            },
            Pass {
                view_projection: [
                    [1., 0., 0., 0.],
                    [0., 1., 0., 0.],
                    [0., 0., 1., 0.],
                    [0., 0., 0., 1.],
                ],
                ..main
            },
        ];
        let mut expected = PassTiles {
            indices: Vec::new(),
            offsets: vec![0],
        };
        for pass in passes {
            expected.indices.extend(
                tiles
                    .iter()
                    .enumerate()
                    .filter(|(_, tile)| tile_visible(tile, &types, pass))
                    .map(|(i, _)| i as u32),
            );
            expected.offsets.push(expected.indices.len() as u32);
        }
        assert_eq!(select_pass_tiles(&tiles, &types, &passes), expected);
    }

    #[test]
    fn arena_and_indirect_layout() {
        assert_eq!(ARENA_BYTES, 16 * 1024 * 1024);
        assert_eq!(size_of::<IndirectCommand>(), INDIRECT_BYTES);
        assert_eq!(std::mem::offset_of!(IndirectCommand, instance_count), 4);
        assert_eq!(std::mem::offset_of!(IndirectCommand, first_index), 8);
        assert_eq!(std::mem::offset_of!(IndirectCommand, vertex_offset), 12);
        assert_eq!(std::mem::offset_of!(IndirectCommand, first_instance), 16);
    }

    #[test]
    fn parts_share_range_and_preserve_signed_vertex_offset() {
        let mut parts = vec![Vec::new(); 2 * TYPE_COUNT];
        parts[2] = vec![Part {
            index_count: 12,
            first_index: 4,
            vertex_offset: -3,
        }];
        parts[200] = vec![
            Part::default(),
            Part {
                index_count: 30,
                first_index: 16,
                vertex_offset: 8,
            },
        ];
        let ranges = [
            PassRange {
                pass: 0,
                far: false,
                type_id: 200,
                offset: 9,
                count: 7,
            },
            PassRange {
                pass: 1,
                far: false,
                type_id: 2,
                offset: 16,
                count: 0,
            },
        ];
        let commands = indirect_commands(2, &ranges, &parts);
        assert_eq!(commands.len(), 6);
        assert_eq!(indirect_index(1, 200, 1, &parts), 5);
        assert_eq!(commands[1].first_instance, 0);
        assert_eq!(commands[2].first_instance, 0);
        assert_eq!(commands[1].instance_count, 7);
        assert_eq!(commands[2].instance_count, 7);
        assert_eq!(commands[2].index_count, 30);
        assert_eq!(commands[3].vertex_offset, -3);
        assert_eq!(commands[3].instance_count, 0);
        assert_eq!(commands[4], IndirectCommand::default());
    }

    #[test]
    fn pass_tiles_reject_light_sphere_and_keep_empty_ranges() {
        let pass = Pass {
            view_projection: [[f32::NAN; 4]; 4],
            shadow: false,
            light: None,
        };
        let tiles: Vec<_> = [0., 100.]
            .into_iter()
            .map(|x| Tile {
                coord: [0, 0],
                index: 0,
                types: [0; 4],
                bounds: [[x, 0., 0.], [x + 1., 1., 1.]],
                distance_squared: 0.,
            })
            .collect();
        let passes = [
            pass,
            Pass {
                light: Some(([0.; 3], 2.)),
                ..pass
            },
            Pass {
                shadow: true,
                ..pass
            },
        ];
        assert_eq!(
            select_pass_tiles(&tiles, &[], &passes),
            PassTiles {
                offsets: vec![0, 2, 3, 3],
                indices: vec![0, 1, 0],
            }
        );
        assert_eq!(select_pass_tiles(&[], &[], &passes).offsets, [0, 0, 0, 0]);
    }
}

/// Main view, four sun cascades, and 32 local shadow layers.
pub const MAX_PASSES: usize = 37;
pub const LOCAL_SIZE: u32 = 64;
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PassGpu {
    pub planes: [[f32; 4]; 6],
    pub light: [f32; 4],
    /// shadow, light enabled, frustum enabled, first packed tile index.
    /// A terminal pass entry carries the final tile offset.
    pub flags: [u32; 4],
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TypeGpu {
    /// Conservative radius from radius(type, frame.wind), max distance, first far distance
    /// (0 without billboards), last near distance.
    pub sphere_distance: [f32; 4],
    pub flags: [u32; 4],
}
impl TypeGpu {
    pub fn new(ty: &FoliageType, wind: super::Wind) -> Self {
        Self {
            sphere_distance: [
                super::radius(ty, wind),
                ty.max_distance,
                ty.billboard_distance,
                ty.billboard_distance + super::BILLBOARD_BAND,
            ],
            flags: [
                u32::from(ty.kind.is_some()),
                u32::from(ty.casts_shadow),
                0,
                0,
            ],
        }
    }
}
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PushConstants {
    pub eye: [f32; 4],
    /// pass count, parts per pass, type count, prefix stage | far pairs << 1.
    pub counts: [u32; 4],
}
/// Owned bindings 2..8; bindings 0 and 1 borrow scatter candidates and ranges.
/// Counters of far pairs exist only with billboards: they double the largest buffer of a view.
pub fn buffer_sizes(part_count: usize, billboards: bool) -> [usize; 7] {
    [
        MAX_PASSES * super::scatter::MAX_TILES as usize * INDEX_BYTES,
        (MAX_PASSES + 1) * size_of::<PassGpu>(),
        TYPE_COUNT * size_of::<TypeGpu>(),
        (RANGE_COUNT + 1 + (1 + usize::from(billboards)) * FAR_RANGE * 64) * 16,
        ARENA_BYTES,
        MAX_PASSES * part_count.max(1) * INDIRECT_BYTES,
        part_count.max(1) * 16,
    ]
}
#[cfg(test)]
mod gpu_tests {
    use super::*;
    #[test]
    fn cull_abi_and_buffer_sizes() {
        assert_eq!(size_of::<PassGpu>(), 128);
        assert_eq!(std::mem::offset_of!(PassGpu, flags), 112);
        assert_eq!(size_of::<TypeGpu>(), 32);
        assert_eq!(size_of::<PushConstants>(), 32);
        let sizes = buffer_sizes(256, false);
        assert_eq!(
            sizes,
            [9699328, 4864, 8192, 10002448, 16777216, 189440, 4096]
        );
        let billboards = buffer_sizes(257, true);
        assert_eq!(billboards[3], 19701776);
        // `foliage_device_limit_reasons` checks the storage range once, for the candidates.
        assert!(
            billboards
                .iter()
                .all(|&size| size <= super::super::scatter::CANDIDATE_BYTES)
        );
        assert_eq!(buffer_sizes(0, false)[5], MAX_PASSES * INDIRECT_BYTES);
        let shared = include_str!("../../shaders/foliage_cull.glsl");
        for (name, value) in [
            ("CULL_TYPES", TYPE_COUNT as u32),
            ("CULL_PASSES", MAX_PASSES as u32),
            ("CULL_RANGES", RANGE_COUNT as u32),
            ("CULL_BUDGET", super::super::LIST_BUDGET),
            ("CULL_LOCAL_SIZE", LOCAL_SIZE),
        ] {
            assert!(shared.contains(&format!("const uint {name} = {value}u;")));
        }
        let transition = include_str!("../../shaders/foliage_card.glsl");
        assert!(transition.contains(&format!("const uint FAR_RANGE = {FAR_RANGE}u;")));
        let band = super::super::BILLBOARD_BAND;
        assert!(transition.contains(&format!("const float BILLBOARD_BAND = {band:.1};")));
        for binding in 0..9 {
            assert!(shared.contains(&format!("layout(set=0,binding={binding},std430)")));
        }
    }
}
