//! CPU preparation and byte layout for foliage pass lists and indirect draws.
use super::{FoliageType, LIST_BUDGET, Pass, PassRange, Tile, tile_visible};

pub const TYPE_COUNT: usize = 256;
pub const INDEX_BYTES: usize = size_of::<u32>();
pub const ARENA_BYTES: usize = LIST_BUDGET as usize * INDEX_BYTES;
pub const INDIRECT_BYTES: usize = 20;

/// Vulkan's five-word DrawIndexedIndirectCommand layout. All parts of a type
/// reference the same arena range through first_instance.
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

/// Parts are packed by ascending type id inside every pass. Empty entries have
/// no command. Callers without resolved mesh parts supply one placeholder part.
pub fn indirect_index(pass: usize, type_id: u8, part: usize, parts: &[Vec<Part>]) -> usize {
    assert_eq!(parts.len(), TYPE_COUNT);
    assert!(part < parts[usize::from(type_id)].len());
    pass * parts.iter().map(Vec::len).sum::<usize>()
        + parts[..usize::from(type_id)]
            .iter()
            .map(Vec::len)
            .sum::<usize>()
        + part
}

pub fn indirect_commands(
    pass_count: usize,
    ranges: &[PassRange],
    parts: &[Vec<Part>],
) -> Vec<IndirectCommand> {
    assert_eq!(parts.len(), TYPE_COUNT);
    let mut commands =
        vec![IndirectCommand::default(); pass_count * parts.iter().map(Vec::len).sum::<usize>()];
    for range in ranges {
        assert!((range.pass as usize) < pass_count);
        assert!(range.offset <= LIST_BUDGET && range.count <= LIST_BUDGET - range.offset);
        for (part_index, part) in parts[usize::from(range.type_id)].iter().enumerate() {
            commands[indirect_index(range.pass as usize, range.type_id, part_index, parts)] =
                IndirectCommand {
                    index_count: part.index_count,
                    instance_count: range.count,
                    first_index: part.first_index,
                    vertex_offset: part.vertex_offset,
                    first_instance: range.offset,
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
    let mut result = PassTiles {
        offsets: vec![0],
        indices: Vec::new(),
    };
    for &pass in passes {
        for (index, tile) in tiles.iter().enumerate() {
            if tile_visible(tile, types, pass) {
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
        let mut parts = vec![Vec::new(); TYPE_COUNT];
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
                type_id: 200,
                offset: 9,
                count: 7,
            },
            PassRange {
                pass: 1,
                type_id: 2,
                offset: 16,
                count: 0,
            },
        ];
        let commands = indirect_commands(2, &ranges, &parts);
        assert_eq!(commands.len(), 6);
        assert_eq!(indirect_index(1, 200, 1, &parts), 5);
        assert_eq!(commands[1].first_instance, 9);
        assert_eq!(commands[2].first_instance, 9);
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
