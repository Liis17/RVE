use engine_files::VirtualPath;
use engine_terrain::{
    CHUNK_CELLS, ChunkCoord, FAR_CHUNK_VERTICES, FAR_VERTEX_STEP, GridRect, Terrain, TerrainDesc,
    TerrainError, TerrainFar, TerrainFarBuilder, TerrainFarSource, TerrainLayer,
};
use std::collections::BTreeMap;

/// Header fields before the Zstandard frame: magic, version, cell size, height step, count.
const HEADER_LEN: usize = 26;
const RECORD_LEN: usize = 50_800;

fn terrain(coords: &[(i32, i32)]) -> Terrain {
    let mut desc = TerrainDesc::new(vec![
        TerrainLayer::new(0, "ground", "/ground.png"),
        TerrainLayer::new(7, "rock", "/rock.png"),
    ]);
    desc.chunks = coords.iter().map(|&(x, z)| ChunkCoord::new(x, z)).collect();
    let mut terrain = Terrain::new(desc).unwrap();
    for &(x, z) in coords {
        let (ox, oz) = (
            i64::from(x) * CHUNK_CELLS as i64,
            i64::from(z) * CHUNK_CELLS as i64,
        );
        let rect = GridRect::new(ox, oz, ox + 257, oz + 257);
        let mut heights = Vec::new();
        let mut weights = Vec::new();
        for gz in oz..oz + 257 {
            for gx in ox..ox + 257 {
                heights.push((gx * 7 + gz * 3).rem_euclid(113) - 5_000 + gx);
                weights.push((gx + gz).rem_euclid(256) as u8);
            }
        }
        terrain.write_heights_q(rect, &heights).unwrap();
        terrain.write_layer_weights(rect, 7, &weights).unwrap();
    }
    terrain
}

fn sources(terrain: &Terrain) -> BTreeMap<ChunkCoord, TerrainFarSource> {
    terrain
        .chunks()
        .map(|(coord, chunk)| {
            let source = TerrainFarSource {
                file_len: chunk.encode().unwrap().len() as u64,
                content_hash: chunk.content_hash(),
            };
            (*coord, source)
        })
        .collect()
}

fn full(terrain: &Terrain) -> TerrainFar {
    TerrainFar::from_terrain(terrain, None, &sources(terrain)).unwrap()
}

const BLOCK: [(i32, i32); 6] = [(-2, -1), (-1, -1), (-1, 0), (0, -1), (0, 0), (1, 1)];

#[test]
fn far_data_round_trips_exact_heights_weights_and_shared_edges() {
    let terrain = terrain(&BLOCK);
    let far = full(&terrain);
    assert_eq!(TerrainFar::decode(&far.encode().unwrap()).unwrap(), far);
    assert_eq!(
        TerrainDesc::far_path(&VirtualPath::parse("maps/a.rveterrain").unwrap())
            .unwrap()
            .as_str()
            .trim_start_matches('/'),
        "maps/a.chunks/far.rvetfar"
    );

    for (coord, chunk) in terrain.chunks() {
        let record = far.chunk(*coord).unwrap();
        assert_eq!(record.palette(), chunk.palette());
        for z in 0..FAR_CHUNK_VERTICES {
            for x in 0..FAR_CHUNK_VERTICES {
                let index = z * FAR_CHUNK_VERTICES + x;
                let (lx, lz) = (x * FAR_VERTEX_STEP, z * FAR_VERTEX_STEP);
                assert_eq!(
                    Some(i64::from(record.base()) + i64::from(record.height_offsets()[index])),
                    chunk.height_q(lx, lz)
                );
                for (slot, id) in chunk.palette().iter().enumerate() {
                    if *id != u8::MAX {
                        assert_eq!(
                            Some(record.vertex_weights()[index][slot]),
                            chunk.layer_weight(lx, lz, *id)
                        );
                    }
                }
            }
        }
        let max = chunk.height_offsets().iter().max().unwrap();
        assert_eq!(
            record.height_range_q(),
            [chunk.base(), chunk.base() + i32::from(*max)]
        );
    }
    let west = far.chunk(ChunkCoord::new(-1, -1)).unwrap();
    let east = far.chunk(ChunkCoord::new(0, -1)).unwrap();
    for z in 0..FAR_CHUNK_VERTICES {
        assert_eq!(
            west.normals()[z * FAR_CHUNK_VERTICES + FAR_CHUNK_VERTICES - 1],
            east.normals()[z * FAR_CHUNK_VERTICES]
        );
    }
}

#[test]
fn streaming_builder_equals_the_build_from_a_loaded_terrain() {
    let terrain = terrain(&BLOCK);
    let mut builder = TerrainFarBuilder::new(terrain.desc());
    let sources = sources(&terrain);
    let mut chunks = terrain.chunks().collect::<Vec<_>>();
    chunks.reverse();
    for (coord, chunk) in chunks {
        builder.add(chunk, sources[coord].file_len).unwrap();
    }
    assert_eq!(builder.finish().unwrap(), full(&terrain));
}

#[test]
fn streaming_builder_rejects_missing_repeated_foreign_and_mismatched_chunks() {
    let terrain = terrain(&[(0, 0), (1, 0)]);
    let (left, right) = (ChunkCoord::new(0, 0), ChunkCoord::new(1, 0));
    let mut builder = TerrainFarBuilder::new(terrain.desc());
    builder.add(terrain.chunk(left).unwrap(), 1).unwrap();
    assert_eq!(
        builder.add(terrain.chunk(left).unwrap(), 1),
        Err(TerrainError::ChunkExists(left))
    );
    assert_eq!(builder.finish(), Err(TerrainError::ChunkMissing(right)));

    let foreign = self::terrain(&[(5, 5)]);
    let mut builder = TerrainFarBuilder::new(terrain.desc());
    assert_eq!(
        builder.add(foreign.chunk(ChunkCoord::new(5, 5)).unwrap(), 1),
        Err(TerrainError::ChunkNotDeclared(ChunkCoord::new(5, 5)))
    );

    // The changed vertex lies between far vertices, so only the full edge digest sees it.
    let mut other = self::terrain(&[(1, 0)]);
    other.set_height_q(256, 2, 0).unwrap();
    let mut builder = TerrainFarBuilder::new(terrain.desc());
    builder.add(terrain.chunk(left).unwrap(), 1).unwrap();
    builder.add(other.chunk(right).unwrap(), 1).unwrap();
    assert_eq!(
        builder.finish(),
        Err(TerrainError::SeamMismatch { a: left, b: right })
    );
}

#[test]
fn partial_update_equals_a_full_rebuild() {
    let mut terrain = terrain(&BLOCK);
    let before = full(&terrain);

    // Heights next to an edge change the neighbour's edge normals.
    terrain
        .write_heights_q(GridRect::new(-1, -40, 0, -36), &[900; 4])
        .unwrap();
    let after = TerrainFar::from_terrain(&terrain, Some(&before), &sources(&terrain)).unwrap();
    assert_eq!(after, full(&terrain));
    assert_ne!(
        before.chunk(ChunkCoord::new(0, -1)).unwrap().normals(),
        after.chunk(ChunkCoord::new(0, -1)).unwrap().normals()
    );

    terrain.remove_chunk(ChunkCoord::new(-1, -1)).unwrap();
    terrain.add_chunk(ChunkCoord::new(1, 0)).unwrap();
    let last = TerrainFar::from_terrain(&terrain, Some(&after), &sources(&terrain)).unwrap();
    assert_eq!(last, full(&terrain));
}

#[test]
fn currency_check_covers_grid_chunk_set_and_file_lengths() {
    let terrain = terrain(&BLOCK);
    let far = full(&terrain);
    let sources = sources(&terrain);
    let len = |coord| sources.get(&coord).map(|source| source.file_len);
    assert!(far.is_current(terrain.desc(), len));

    let changed = ChunkCoord::new(0, 0);
    assert!(!far.is_current(terrain.desc(), |coord| {
        len(coord).map(|len| len + u64::from(coord == changed))
    }));
    assert!(!far.is_current(terrain.desc(), |coord| {
        (coord != changed).then(|| len(coord)).flatten()
    }));
    let mut desc = terrain.desc().clone();
    desc.cell_size = 2.0;
    assert!(!far.is_current(&desc, len));
    let mut desc = terrain.desc().clone();
    desc.height_step *= 2.0;
    assert!(!far.is_current(&desc, len));
    let mut desc = terrain.desc().clone();
    desc.chunks[0] = ChunkCoord::new(9, 9);
    assert!(!far.is_current(&desc, len));
}

#[test]
fn heights_hash_ignores_base_split_layers_and_foliage() {
    let coord = ChunkCoord::new(0, 0);
    let mut terrain = terrain(&[(0, 0)]);
    let original = terrain.chunk(coord).unwrap().clone();
    terrain.set_layer_weight(3, 3, 7, 200).unwrap();
    let painted = terrain.chunk(coord).unwrap();
    assert_eq!(painted.heights_hash(), original.heights_hash());
    assert_ne!(painted.content_hash(), original.content_hash());

    terrain.set_height_q(3, 3, 12).unwrap();
    assert_ne!(
        terrain.chunk(coord).unwrap().heights_hash(),
        original.heights_hash()
    );

    // Known value: a flat chunk at quantum zero with domain v1.
    let mut expected = b"RVE terrain chunk heights v1\0".to_vec();
    expected.resize(expected.len() + 257 * 257 * 4, 0);
    let flat = engine_terrain::TerrainChunk::new(coord, 0).unwrap();
    assert_eq!(flat.heights_hash(), *blake3::hash(&expected).as_bytes());
}

/// Rewrites the decoded payload and packs it back under the original header.
fn patched(bytes: &[u8], edit: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let mut payload = zstd::stream::decode_all(&bytes[HEADER_LEN..]).unwrap();
    edit(&mut payload);
    let mut result = bytes[..HEADER_LEN].to_vec();
    result.extend(zstd::stream::encode_all(payload.as_slice(), 1).unwrap());
    result
}

#[test]
fn decoder_rejects_damaged_files_and_limits() {
    let bytes = full(&terrain(&[(0, 0), (1, 0)])).encode().unwrap();
    let is_invalid = |bytes: &[u8]| {
        matches!(
            TerrainFar::decode(bytes),
            Err(TerrainError::InvalidFarFile(_))
        )
    };
    for len in [0, 3, HEADER_LEN - 1, HEADER_LEN, bytes.len() - 1] {
        assert!(is_invalid(&bytes[..len]), "{len}");
    }
    let edited = |offset: usize, value: &[u8]| {
        let mut bytes = bytes.clone();
        bytes[offset..offset + value.len()].copy_from_slice(value);
        bytes
    };
    assert!(is_invalid(&edited(0, b"NOPE")));
    assert_eq!(
        TerrainFar::decode(&edited(4, &2_u16.to_le_bytes())),
        Err(TerrainError::UnsupportedFarVersion(2))
    );
    assert!(is_invalid(&edited(6, &f64::NAN.to_le_bytes())));
    assert!(is_invalid(&edited(22, &1_025_u32.to_le_bytes())));
    assert!(is_invalid(&edited(22, &u32::MAX.to_le_bytes())));
    assert!(is_invalid(&edited(22, &1_u32.to_le_bytes())));
    assert!(is_invalid(&edited(22, &3_u32.to_le_bytes())));
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert!(is_invalid(&trailing));

    // Reversed and repeated coordinates.
    assert!(is_invalid(
        &patched(&bytes, |payload| payload.rotate_left(RECORD_LEN))
    ));
    assert!(is_invalid(&patched(&bytes, |payload| payload
        .copy_within(..RECORD_LEN, RECORD_LEN))));
    // The last weight vertex no longer sums to 255; the height range excludes the base.
    assert!(is_invalid(&patched(&bytes, |payload| {
        *payload.last_mut().unwrap() ^= 1;
    })));
    assert!(is_invalid(&patched(&bytes, |payload| {
        payload[8..12].copy_from_slice(&i32::MAX.to_le_bytes());
    })));
    // A height on the shared edge of the first chunk differs from its neighbour.
    let edge = 100 + (FAR_CHUNK_VERTICES - 1) * 2;
    assert!(matches!(
        TerrainFar::decode(&patched(&bytes, |payload| payload[edge] ^= 1)),
        Err(TerrainError::SeamMismatch { .. })
    ));
}
