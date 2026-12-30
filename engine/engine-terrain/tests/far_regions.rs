use engine_files::VirtualPath;
use engine_terrain::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, FAR_CHUNK_VERTICES, FarRegionCoord, FarRegionHeader,
    FarRegionIndex, FoliageCell, SurfacePoint, Terrain, TerrainChunk, TerrainCoverage, TerrainDesc,
    TerrainError, TerrainFar, TerrainFarBuilder, TerrainFarChunk, TerrainLayer,
};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

const HOME: FarRegionCoord = FarRegionCoord { x: 0, z: 0 };
const HEADER: usize = 64;
const ENTRY: usize = 120;
const BLOCK: usize = 50_728;

fn c(x: i32, z: i32) -> ChunkCoord {
    ChunkCoord::new(x, z)
}

fn desc(coords: &[ChunkCoord]) -> TerrainDesc {
    let mut d = TerrainDesc::new(vec![
        TerrainLayer::new(0, "ground", "ground.png"),
        TerrainLayer::new(7, "rock", "rock.png"),
    ]);
    d.chunks = coords.to_vec();
    d
}

fn flat(coord: ChunkCoord) -> Result<(TerrainChunk, u64), TerrainError> {
    Ok((TerrainChunk::new(coord, 0)?, 1000))
}

fn slice(bytes: &[u8], range: Range<u64>) -> &[u8] {
    &bytes[range.start as usize..range.end as usize]
}

fn index(coverage: &TerrainCoverage<'_>, region: FarRegionCoord, bytes: &[u8]) -> FarRegionIndex {
    let len = bytes.len() as u64;
    let header = coverage
        .decode_header(
            region,
            len,
            slice(bytes, FarRegionHeader::range(len).unwrap()),
        )
        .unwrap();
    header
        .decode_index(slice(bytes, header.index_range()))
        .unwrap()
}

fn decode(idx: &FarRegionIndex, bytes: &[u8], coord: ChunkCoord) -> TerrainFarChunk {
    idx.decode_chunk(coord, slice(bytes, idx.entry(coord).unwrap().range.clone()))
        .unwrap()
}

#[test]
fn terrain_coverage_shares_the_sorted_index_but_never_accepts_topology_in_settings() {
    let coords = [c(6, 2), c(-1, 3), c(3, 6)];
    let coverage = TerrainCoverage::owned(desc(&coords)).unwrap();
    let mut settings = desc(&[]);
    settings.height_step *= 2.;
    let updated = coverage.with_settings(settings).unwrap();
    assert_eq!(updated.description().chunks, coords);
    assert_ne!(
        coverage.description().height_step,
        updated.description().height_step
    );
    let r = FarRegionCoord::of(coords[0]);
    assert!(std::ptr::eq(
        updated.region_chunks(r),
        coverage.region_chunks(r)
    ));
    assert!(coverage.with_settings(desc(&[c(0, 0)])).is_err());
    let mut bad = desc(&[]);
    bad.height_step = 0.;
    assert!(coverage.with_settings(bad).is_err());
}

#[test]
fn sparse_coverage_handles_empty_regions_holes_and_signed_extremes() {
    let empty = desc(&[]);
    let coverage = TerrainCoverage::new(&empty).unwrap();
    assert_eq!(coverage.regions().count(), 0);
    assert_eq!(
        coverage.build_region(HOME, |_| unreachable!()),
        Err(TerrainError::InvalidRegion)
    );
    assert_eq!(coverage.affected_regions(c(0, 0)), [HOME]);
    assert!(TerrainCoverage::new(&desc(&[c(-2, 0), c(-2, 0)])).is_err());
    let mut invalid = desc(&[]);
    invalid.cell_size = f64::NAN;
    assert!(TerrainCoverage::new(&invalid).is_err());

    let min = c(i32::MIN, i32::MIN);
    let max = c(i32::MAX, i32::MAX);
    let d = desc(&[max, c(-1, 0), c(-17, 16), min, c(-16, 0), c(-1, 2)]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    assert_eq!(
        coverage
            .regions()
            .map(|(r, _)| (r.x, r.z))
            .collect::<Vec<_>>(),
        [
            (-134217728, -134217728),
            (-2, 1),
            (-1, 0),
            (134217727, 134217727)
        ]
    );
    assert_eq!(
        coverage.region_chunks(FarRegionCoord::of(c(-1, 1))),
        [c(-16, 0), c(-1, 0), c(-1, 2)]
    );
    assert!(coverage.region_chunks(HOME).is_empty());
    assert!(!coverage.contains(c(-1, 1)));
    for coord in [min, max] {
        let region = FarRegionCoord::of(coord);
        assert_eq!(coverage.affected_regions(coord), [region]);
        let bytes = coverage.build_region(region, flat).unwrap();
        assert_eq!(
            decode(&index(&coverage, region, &bytes), &bytes, coord).coord(),
            coord
        );
    }
    let path = VirtualPath::parse("Maps/Big.World.RveTerrain").unwrap();
    assert_eq!(
        TerrainDesc::far_region_path(&path, FarRegionCoord::of(c(-17, 16)))
            .unwrap()
            .as_str(),
        "Maps/Big.World.chunks/far/r_-2_1.rvetfar"
    );
    assert!(TerrainDesc::far_region_path(&VirtualPath::parse("wrong.bin").unwrap(), HOME).is_err());
}

#[test]
fn one_region_reads_only_its_exact_halo_at_every_world_size() {
    let square = |side: i32| (-1..side - 1).flat_map(move |x| (-1..side - 1).map(move |z| c(x, z)));
    let expected: BTreeSet<_> = square(18).collect();
    let mut reference = None;
    for side in [32, 64, 128] {
        let d = desc(&square(side).collect::<Vec<_>>());
        let coverage = TerrainCoverage::new(&d).unwrap();
        let mut calls = BTreeSet::new();
        let bytes = coverage
            .build_region(HOME, |coord| {
                assert!(calls.insert(coord), "duplicate read of {coord}");
                flat(coord)
            })
            .unwrap();
        assert_eq!(calls, expected);
        assert_eq!(calls.len(), 324);
        assert_eq!(coverage.region_chunks(HOME).len(), 256);
        assert_eq!(size_of::<ChunkCoord>(), 8);
        let len = bytes.len() as u64;
        // Supply only the requested metadata slices, then only a single selected frame.
        let header = coverage
            .decode_header(
                HOME,
                len,
                slice(&bytes, FarRegionHeader::range(len).unwrap()),
            )
            .unwrap();
        assert_eq!(header.index_range(), 64..30_784);
        assert_eq!(coverage.region_prefix_range(HOME, len).unwrap(), 0..30_784);
        let idx = header
            .decode_index(slice(&bytes, header.index_range()))
            .unwrap();
        assert_eq!(idx.entries().len(), 256);
        let coord = c(12, 10);
        let entry = idx.entry(coord).unwrap();
        let (chunk, len) = flat(coord).unwrap();
        assert_eq!(entry.file_len, len);
        assert_eq!(entry.content_hash, chunk.content_hash());
        assert_eq!(entry.heights_hash, chunk.heights_hash());
        assert_eq!(decode(&idx, &bytes, coord).coord(), coord);
        eprintln!(
            "{} chunks, {} reads, {} bytes of metadata, {} bytes for one flat frame",
            d.chunks.len(),
            calls.len(),
            header.index_range().end,
            entry.range.end - entry.range.start
        );
        if let Some(original) = &reference {
            assert!(original == &bytes);
        } else {
            reference = Some(bytes);
        }
    }
    // Occupied but unrelated chunks in the surrounding ring must not be read.
    let mut d = desc(&[
        c(0, 0),
        c(0, 1),
        c(-1, 0),
        c(-1, -1),
        c(-1, 2),
        c(-1, 3),
        c(16, 16),
    ]);
    d.chunks
        .extend((1..=16_384).map(|i| c(i * 100_000, -i * 100_000)));
    let coverage = TerrainCoverage::new(&d).unwrap();
    let mut reads = vec![];
    coverage
        .build_region(HOME, |coord| {
            reads.push(coord);
            flat(coord)
        })
        .unwrap();
    reads.sort_unstable();
    assert_eq!(reads, [c(-1, -1), c(-1, 0), c(-1, 2), c(0, 0), c(0, 1)]);
}

fn sloped(coord: ChunkCoord) -> TerrainChunk {
    let mut palette = [u8::MAX; 8];
    let mut weights = [0; 8];
    let reversed = coord.x == 0;
    palette[..2].copy_from_slice(if reversed { &[7, 0] } else { &[0, 7] });
    weights[..2].copy_from_slice(if reversed { &[50, 205] } else { &[205, 50] });
    let heights = (0..CHUNK_VERTICES.pow(2))
        .map(|i| {
            let x = i64::from(coord.x) * 256 + (i % CHUNK_VERTICES) as i64;
            let z = i64::from(coord.z) * 256 + (i / CHUNK_VERTICES) as i64;
            3 * x - 4 * z + (x + z).rem_euclid(13)
        })
        .collect();
    TerrainChunk::from_parts(
        coord,
        heights,
        palette,
        vec![weights; CHUNK_VERTICES.pow(2)],
        vec![FoliageCell::EMPTY; CHUNK_CELLS.pow(2)],
    )
    .unwrap()
}

#[test]
fn l0_matches_v1_on_both_sides_of_seams_with_permuted_palettes() {
    let mut d = desc(&[c(0, 0), c(0, -1), c(-1, 0), c(-1, -1), c(1, 1), c(1, 0)]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let mut v1 = TerrainFarBuilder::new(&d);
    let mut decoded = BTreeMap::new();
    for (region, coords) in coverage.regions() {
        let bytes = coverage
            .build_region(region, |coord| {
                let chunk = sloped(coord);
                let len = chunk.encode()?.len() as u64;
                if FarRegionCoord::of(coord) == region {
                    v1.add(&chunk, len)?;
                }
                Ok((chunk, len))
            })
            .unwrap();
        assert!(matches!(
            TerrainFar::decode(&bytes),
            Err(TerrainError::UnsupportedFarVersion(2))
        ));
        let idx = index(&coverage, region, &bytes);
        for &coord in coords {
            decoded.insert(coord, decode(&idx, &bytes, coord));
        }
    }
    let far = v1.finish().unwrap();
    for record in far.chunks() {
        assert_eq!(&decoded[&record.coord()], record);
    }
    for (a, b) in [
        (c(-1, 0), c(0, 0)),
        (c(0, 0), c(-1, -1)),
        (c(-1, 0), c(0, -1)),
        (c(0, 0), c(0, -1)),
    ] {
        decoded[&a].validate_seam(&decoded[&b]).unwrap();
        decoded[&b].validate_seam(&decoded[&a]).unwrap();
    }
    let locate = |x, z| {
        SurfacePoint::locate_exact([0.; 3], x, z, d.cell_size, d.height_step, |coord| {
            coverage.contains(coord)
        })
    };
    assert!(locate(10., 300.).is_none());
    assert_eq!(locate(0., 0.).unwrap().coord(), c(-1, -1));
    for (x, z) in [(0., 0.), (-0.25, 3.), (0.25, -6.), (0., 12.), (258.5, 256.)] {
        let p = locate(x, z).unwrap();
        let sample = p.approximate(&decoded[&p.coord()]).unwrap();
        assert_eq!(
            sample,
            p.approximate(far.chunk(p.coord()).unwrap()).unwrap()
        );
        assert!(sample.approximate);
        assert_eq!(sample.layers[0].0, 0);
        assert!((sample.layers[0].1 - 205. / 255.).abs() < 1e-10);
    }
    let original = coverage.build_region(HOME, flat).unwrap();
    d.chunks.reverse();
    assert_eq!(
        original,
        TerrainCoverage::new(&d)
            .unwrap()
            .build_region(HOME, flat)
            .unwrap()
    );
}

fn build(coverage: &TerrainCoverage<'_>, terrain: &Terrain, region: FarRegionCoord) -> Vec<u8> {
    coverage
        .build_region(region, |coord| {
            let chunk = terrain.chunk(coord).unwrap();
            Ok((chunk.clone(), chunk.encode()?.len() as u64))
        })
        .unwrap()
}

fn rebuild(terrain: &Terrain) -> BTreeMap<FarRegionCoord, Vec<u8>> {
    let coverage = TerrainCoverage::new(terrain.desc()).unwrap();
    coverage
        .regions()
        .map(|(r, _)| (r, build(&coverage, terrain, r)))
        .collect()
}

#[test]
fn halo_edit_removal_and_addition_match_a_full_rebuild() {
    let changed = c(16, 16);
    let inside = c(15, 16);
    let west = FarRegionCoord::of(inside);
    let east = FarRegionCoord::of(changed);
    let mut terrain =
        Terrain::new(desc(&[changed, inside, c(15, 15), c(16, 15), c(32, 32)])).unwrap();
    let mut files = rebuild(&terrain);
    let read = |t: &Terrain, bytes: &[u8], coord| {
        let coverage = TerrainCoverage::new(t.desc()).unwrap();
        decode(
            &index(&coverage, FarRegionCoord::of(coord), bytes),
            bytes,
            coord,
        )
    };
    let before = read(&terrain, &files[&west], inside);
    for action in 0..3 {
        match action {
            0 => terrain.set_height_q(4097, 4100, 128).unwrap(),
            1 => {
                terrain.remove_chunk(changed).unwrap();
            }
            _ => terrain.add_chunk(changed).unwrap(),
        }
        let coverage = TerrainCoverage::new(terrain.desc()).unwrap();
        let affected = coverage.affected_regions(changed);
        assert_eq!(affected, [HOME, west, FarRegionCoord::of(c(16, 15)), east]);
        for r in affected {
            if coverage.region_chunks(r).is_empty() {
                assert_eq!(r, east);
                files.remove(&r);
            } else {
                files.insert(r, build(&coverage, &terrain, r));
            }
        }
        assert_eq!(files, rebuild(&terrain));
        let after = read(&terrain, &files[&west], inside);
        assert_eq!(before.content_hash(), after.content_hash());
        if action == 0 {
            assert_ne!(before.normals(), after.normals());
            let neighbor = read(&terrain, &files[&east], changed);
            after.validate_seam(&neighbor).unwrap();
            assert!(matches!(
                before.validate_seam(&neighbor),
                Err(TerrainError::SeamMismatch { .. })
            ));
        } else {
            assert_eq!(after, before);
            assert_eq!(files.contains_key(&east), action == 2);
        }
    }
}

#[test]
fn builder_checks_source_errors_ids_and_full_resolution_halo_edges_and_corners() {
    let a = c(15, 15);
    for b in [c(16, 15), c(16, 16)] {
        let d = desc(&[b, a]);
        let coverage = TerrainCoverage::new(&d).unwrap();
        let with_halo = |halo: TerrainChunk| {
            let read = |coord| {
                if coord == a {
                    flat(coord)
                } else {
                    Ok((halo.clone(), 1000))
                }
            };
            let result = coverage.build_region(HOME, read);
            let checked = coverage.validate_region(HOME, read);
            assert_eq!(result.as_ref().map(|_| ()), checked.as_ref().map(|_| ()));
            result
        };
        coverage.validate_region(HOME, flat).unwrap();
        assert_eq!(
            coverage.build_region(HOME, |coord| {
                if coord == b {
                    Err(TerrainError::ChunkMissing(b))
                } else {
                    flat(coord)
                }
            }),
            Err(TerrainError::ChunkMissing(b))
        );
        assert_eq!(
            coverage.build_region(HOME, |coord| Ok((TerrainChunk::new(coord, 0)?, 0))),
            Err(TerrainError::InvalidChunkLength)
        );
        assert_eq!(
            with_halo(flat(a).unwrap().0),
            Err(TerrainError::CoordMismatch {
                expected: b,
                actual: a
            })
        );
        assert_eq!(
            with_halo(TerrainChunk::new(b, 9).unwrap()),
            Err(TerrainError::UnknownLayerId(9))
        );
        let mut chunk = flat(b).unwrap().0;
        chunk
            .set_foliage(
                2,
                3,
                FoliageCell {
                    type_id: 6,
                    density: 30,
                },
            )
            .unwrap();
        assert_eq!(with_halo(chunk), Err(TerrainError::UnknownFoliageTypeId(6)));
        // An unsampled edge vertex or the sole shared corner.
        let z = if a.z == b.z { 3 } else { 0 };
        let mut chunk = flat(b).unwrap().0;
        chunk.set_height_q(0, z, 1).unwrap();
        assert_eq!(with_halo(chunk), Err(TerrainError::SeamMismatch { a, b }));
        let mut chunk = flat(b).unwrap().0;
        chunk.set_layer_weight(0, z, 7, 51).unwrap();
        assert_eq!(with_halo(chunk), Err(TerrainError::SeamMismatch { a, b }));
    }
}

// Recompute the wire checksum so malformed inputs exercise the structural checks.
fn resign(bytes: &mut [u8], count: usize) {
    let digest = blake3::Hasher::new()
        .update(&bytes[..32])
        .update(&bytes[HEADER..HEADER + count * ENTRY])
        .finalize();
    bytes[32..HEADER].copy_from_slice(digest.as_bytes());
}

#[test]
fn combined_prefix_is_bounded_by_membership_and_checks_both_sections() {
    let d = desc(&[c(0, 0), c(0, 1)]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let mut bytes = coverage.build_region(HOME, flat).unwrap();
    let len = bytes.len() as u64;
    let end = HEADER + 2 * ENTRY;
    let range = coverage.region_prefix_range(HOME, len).unwrap();
    assert_eq!(range, 0..end as u64);
    let idx = coverage
        .decode_region_prefix(HOME, len, slice(&bytes, range))
        .unwrap();
    assert_eq!(idx.entries()[0].range.start, end as u64);
    assert_eq!(decode(&idx, &bytes, c(0, 1)).coord(), c(0, 1));
    assert!(
        coverage
            .region_prefix_range(FarRegionCoord { x: -1, z: 0 }, len)
            .is_err()
    );
    for size in [0, end as u64 + 1, u64::MAX] {
        assert!(coverage.region_prefix_range(HOME, size).is_err());
    }
    for size in [0, HEADER - 1, HEADER, end - 1, end + 1] {
        assert!(
            coverage
                .decode_region_prefix(HOME, len, &bytes[..size])
                .is_err()
        );
    }
    for offset in [0, 30, 32, HEADER, end - 1] {
        bytes[offset] ^= 1;
        assert!(
            coverage
                .decode_region_prefix(HOME, len, &bytes[..end])
                .is_err()
        );
        bytes[offset] ^= 1;
    }
}

#[test]
fn header_and_index_reject_wrong_grid_coverage_and_noncontiguous_ranges() {
    let d = desc(&[c(0, 0), c(0, 1)]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let bytes = coverage.build_region(HOME, flat).unwrap();
    let len = bytes.len() as u64;
    let end = HEADER + 2 * ENTRY;
    for size in [0, 63, 64, u64::MAX] {
        assert!(FarRegionHeader::range(size).is_err());
    }
    for size in [0, 63, 65] {
        assert!(coverage.decode_header(HOME, len, &bytes[..size]).is_err());
    }
    assert!(
        coverage
            .decode_header(FarRegionCoord { x: 0, z: 1 }, len, &bytes[..HEADER])
            .is_err()
    );
    for offset in [0, 4, 6, 14, 22, 26, 30, 31] {
        let mut bad = bytes.clone();
        bad[offset] ^= 1;
        resign(&mut bad, 2);
        assert!(
            coverage.decode_header(HOME, len, &bad[..HEADER]).is_err(),
            "{offset}"
        );
    }
    let header = coverage.decode_header(HOME, len, &bytes[..HEADER]).unwrap();
    for size in [HEADER, end - 1, end + 1] {
        assert!(header.decode_index(&bytes[HEADER..size]).is_err());
    }
    let different = desc(&[c(0, 0), c(0, 2)]);
    assert!(
        TerrainCoverage::new(&different)
            .unwrap()
            .decode_header(HOME, len, &bytes[..HEADER])
            .unwrap()
            .decode_index(&bytes[HEADER..end])
            .is_err()
    );
    let valid = |bytes: &[u8], size| {
        coverage
            .decode_header(HOME, size, &bytes[..HEADER])
            .and_then(|header| header.decode_index(&bytes[HEADER..end]))
            .is_ok()
    };
    assert!(!valid(&bytes, len + 1));
    assert!(!valid(&bytes, len - 1));
    for offset in [32, HEADER + 16, HEADER + 48, HEADER + 88] {
        let mut bad = bytes.clone();
        bad[offset] ^= 1;
        assert!(!valid(&bad, len));
    }
    let second = index(&coverage, HOME, &bytes).entries()[1].range.start as u32;
    for (offset, value) in [
        (0, 16),
        (4, 1),
        (ENTRY + 4, 0),
        (8, 0),
        (80, 0),
        (80, u32::MAX),
        (84, 0),
        (84, u32::MAX),
        (ENTRY + 80, second - 1),
        (ENTRY + 80, second + 1),
        (ENTRY + 84, 1),
    ] {
        let mut bad = bytes.clone();
        bad[HEADER + offset..HEADER + offset + 4].copy_from_slice(&value.to_le_bytes());
        resign(&mut bad, 2);
        assert!(!valid(&bad, len), "{offset} = {value}");
    }
    let mut reversed = bytes.clone();
    reversed[HEADER..end].rotate_left(ENTRY);
    resign(&mut reversed, 2);
    assert!(!valid(&reversed, len));
}

#[test]
fn independent_frame_reads_do_not_depend_on_other_blocks() {
    let (a, b) = (c(0, 0), c(1, 0));
    let d = desc(&[a, b]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let mut bytes = coverage.build_region(HOME, flat).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    let idx = index(&coverage, HOME, &bytes);
    assert_eq!(decode(&idx, &bytes, a).coord(), a);
    let bad = slice(&bytes, idx.entry(b).unwrap().range.clone());
    assert!(idx.decode_chunk(b, bad).is_err());
    assert!(idx.decode_chunk(a, bad).is_err());
    let good = slice(&bytes, idx.entry(a).unwrap().range.clone());
    assert!(idx.decode_chunk(a, &good[..good.len() - 1]).is_err());
    assert!(idx.decode_chunk(c(0, 1), good).is_err());
}

#[test]
fn recomputed_hashes_do_not_bypass_single_frame_and_record_validation() {
    let coord = c(0, 0);
    let d = desc(&[coord]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let bytes = coverage.build_region(HOME, flat).unwrap();
    let start = HEADER + ENTRY;
    let frame = &bytes[start..];
    let payload = zstd::bulk::decompress(frame, BLOCK).unwrap();
    assert_eq!(payload.len(), BLOCK);
    let check = |frame: &[u8]| {
        let mut edited = bytes[..start].to_vec();
        edited[HEADER + 84..HEADER + 88].copy_from_slice(&(frame.len() as u32).to_le_bytes());
        edited[HEADER + 88..start].copy_from_slice(blake3::hash(frame).as_bytes());
        resign(&mut edited, 1);
        edited.extend_from_slice(frame);
        index(&coverage, HOME, &edited).decode_chunk(coord, frame)
    };
    assert!(check(frame).is_ok());
    for bad in [
        [frame, frame].concat(),
        [frame, &[0]].concat(),
        frame[1..].to_vec(),
        zstd::bulk::compress(&payload[..BLOCK - 1], 3).unwrap(),
        zstd::bulk::compress(&vec![0; BLOCK + 1], 3).unwrap(),
    ] {
        assert!(check(&bad).is_err());
    }
    let normals = 28 + FAR_CHUNK_VERTICES.pow(2) * 2;
    let weights = normals + FAR_CHUNK_VERTICES.pow(2) * 2;
    for (offset, value) in [
        (0, 1),
        (8, 1),
        (14, 1),
        (16, 1),
        (20, 9),
        (21, 0),
        (28, 1),
        (normals, 128),
        (weights, 0),
        (BLOCK - 1, 1),
    ] {
        let mut bad = payload.clone();
        bad[offset] = value;
        let result = check(&zstd::bulk::compress(&bad, 3).unwrap());
        assert!(result.is_err(), "payload byte {offset}");
        if offset == 20 {
            assert_eq!(result, Err(TerrainError::UnknownLayerId(9)));
        }
    }
}

#[test]
fn far_hierarchy_preserves_sparse_nested_nodes_and_signed_limits() {
    use engine_terrain::{FarHierarchy, FarTileKey};
    for x in [-32767, -17, -1, 0, 32767] {
        let coord = c(x, x);
        let d = desc(&[coord]);
        let coverage = TerrainCoverage::new(&d).unwrap();
        let region = FarRegionCoord::of(coord);
        let bytes = coverage.build_region(region, flat).unwrap();
        let idx = index(&coverage, region, &bytes);
        let hierarchy = FarHierarchy::new(&coverage, [&idx], &[[0.5, 1., 0.], [0.; 3]]).unwrap();
        let page = hierarchy
            .decode_page(
                &idx,
                coord,
                slice(&bytes, idx.entry(coord).unwrap().range.clone()),
            )
            .unwrap();
        let mut tile = hierarchy.leaf(&page, |_| None).unwrap();
        for level in 1..=4 {
            let key = FarTileKey::of(coord, level).unwrap();
            assert!(hierarchy.parent(key, [None; 4]).is_err());
            let mut children = [None; 4];
            let quadrant = tile.key().x.rem_euclid(2) + tile.key().z.rem_euclid(2) * 2;
            children[quadrant as usize] = Some(&tile);
            let next = hierarchy.parent(key, children).unwrap();
            let local = x.rem_euclid(1 << level) as usize;
            assert_eq!(next.rows()[local], 1 << local);
            assert_eq!(next.rows().iter().map(|r| r.count_ones()).sum::<u32>(), 1);
            let k = local * (64 >> level);
            for i in [k, k + (64 >> level)] {
                assert_eq!(next.rgba()[i * 66], [188, 255, 0, 204]);
            }
            tile = next;
        }
        assert_eq!((tile.key().x, tile.key().z), (region.x, region.z));
    }
    for x in [i32::MIN, -32768, 32768, i32::MAX] {
        let error = FarTileKey::of(c(x, 0), 4).unwrap_err().to_string();
        assert!(error.contains("GPU") && error.contains("32767"), "{error}");
        let coverage = TerrainCoverage::owned(desc(&[c(x, x)])).unwrap();
        assert!(FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).is_err());
    }
}

#[test]
fn far_hierarchy_requires_neighbor_and_rejects_mixed_region_revisions() {
    use engine_terrain::FarHierarchy;
    let a = c(15, 15);
    let b = c(16, 16);
    let d = desc(&[a, b]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let region = FarRegionCoord::of(b);
    let bytes = coverage.build_region(HOME, flat).unwrap();
    let other = coverage.build_region(region, flat).unwrap();
    let ia = index(&coverage, HOME, &bytes);
    let ib = index(&coverage, region, &other);
    let make = || FarHierarchy::new(&coverage, [&ia, &ib], &[[0.; 3]; 2]).unwrap();
    let h = make();
    let page = h
        .decode_page(&ia, a, slice(&bytes, ia.entry(a).unwrap().range.clone()))
        .unwrap();
    let raw = slice(&other, ib.entry(b).unwrap().range.clone());
    let stale = make().decode_page(&ib, b, raw).unwrap();
    assert!(h.leaf(&page, |_| None).is_err());
    assert!(h.leaf(&page, |_| Some(&stale)).is_err());
    let live = h.decode_page(&ib, b, raw).unwrap();
    h.leaf(&page, |_| Some(&live)).unwrap();
    let changed = coverage
        .build_region(region, |c| Ok((TerrainChunk::new(c, 0)?, 1200)))
        .unwrap();
    let replacement = index(&coverage, region, &changed);
    let mut local = FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).unwrap();
    assert!(local.decode_page(&ib, b, raw).is_err());
    assert!(local.pin_region(&ib).unwrap());
    assert!(!local.pin_region(&ib).unwrap());
    assert!(local.pin_region(&replacement).is_err());
    assert!(local.pin_region(&ia).unwrap());
    let current = local.decode_page(&ib, b, raw).unwrap();
    assert!(local.leaf(&page, |_| Some(&current)).is_err());
    let mut other = FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).unwrap();
    assert!(other.pin_region(&replacement).unwrap());
    assert!(other.pin_region(&ib).is_err());
    assert!(FarHierarchy::new(&coverage, [&ia], &[[0.; 3]; 2]).is_err());
    let original = flat(b).unwrap().0;
    h.validate_full(&ib, &original).unwrap();
    assert!(h.validate_full(&replacement, &original).is_err());
    assert!(h.validate_full(&ib, &sloped(b)).is_err());
    assert!(
        h.decode_page(
            &replacement,
            b,
            slice(&changed, replacement.entry(b).unwrap().range.clone())
        )
        .is_err()
    );
}

#[test]
fn far_hierarchy_keeps_i32_relief_extrema_and_uses_more_than_eight_layers() {
    use engine_terrain::{FarHierarchy, FarTileKey};
    let mut d = TerrainDesc::new(
        (0..16)
            .map(|id| TerrainLayer::new(id + 1, format!("layer{id}"), format!("{id}.png")))
            .collect(),
    );
    d.chunks = vec![c(0, 0), c(3, 3)];
    let coverage = TerrainCoverage::new(&d).unwrap();
    let bytes = coverage
        .build_region(HOME, |coord| {
            let second = coord.x != 0;
            let mut heights = vec![
                if second {
                    2_000_000_000
                } else {
                    -2_000_000_000
                };
                257 * 257
            ];
            heights[258] += if second { 123 } else { -456 };
            let palette = std::array::from_fn(|i| if second { 16 - i as u8 } else { 8 - i as u8 });
            let weights = vec![[31, 32, 32, 32, 32, 32, 32, 32]; 257 * 257];
            Ok((
                TerrainChunk::from_parts(
                    coord,
                    heights,
                    palette,
                    weights,
                    vec![FoliageCell::EMPTY; 256 * 256],
                )?,
                10000,
            ))
        })
        .unwrap();
    let idx = index(&coverage, HOME, &bytes);
    let mut means = [[0.; 3]; 16];
    means[0][0] = 1.;
    means[8][1] = 1.;
    let hierarchy = FarHierarchy::new(&coverage, [&idx], &means).unwrap();
    let l1 = |coord: ChunkCoord| {
        let page = hierarchy
            .decode_page(
                &idx,
                coord,
                slice(&bytes, idx.entry(coord).unwrap().range.clone()),
            )
            .unwrap();
        let leaf = hierarchy.leaf(&page, |_| None).unwrap();
        let mut children = [None; 4];
        children[coord.x as usize] = Some(&leaf);
        hierarchy
            .parent(FarTileKey::of(coord, 1).unwrap(), children)
            .unwrap()
    };
    let a = l1(c(0, 0));
    let b = l1(c(3, 3));
    let parent = hierarchy
        .parent(
            FarTileKey::of(c(0, 0), 2).unwrap(),
            [Some(&a), None, None, Some(&b)],
        )
        .unwrap();
    assert_eq!(parent.height_range_q(), [-2_000_000_456, 2_000_000_123]);
    assert_eq!(
        [parent.heights()[0], parent.heights()[4224]],
        [-2_000_000_000, 2_000_000_000]
    );
    assert_eq!(parent.rgba()[0], [99, 0, 0, 204]);
    assert_eq!(parent.rgba()[4224], [0, 99, 0, 204]);
    assert_eq!(parent.rows()[0..4], [1, 0, 0, 8]);
}

#[test]
fn source_hierarchy_checks_the_complete_halo_without_loading_neighbor_regions() {
    use engine_terrain::{FarHierarchy, TerrainFarSource};
    use std::sync::Arc;
    let a = c(-1, -1);
    let b = c(0, 0);
    let outside = c(10, 10);
    let d = desc(&[a, b, outside]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let mut h = FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).unwrap();
    let identity = |n| {
        assert_ne!(n, outside);
        let (t, file_len) = flat(n)?;
        Ok(TerrainFarSource {
            file_len,
            content_hash: t.content_hash(),
        })
    };
    let read = |n| Ok(Arc::new(flat(n)?.0));
    let mut reads = Vec::new();
    let tile = h
        .source_leaf(a, None, identity, |n| {
            reads.push(n);
            read(n)
        })
        .unwrap();
    assert_eq!(reads, [a, b]);
    h.validate_source(&flat(b).unwrap().0).unwrap();
    assert!(h.validate_source(&flat(outside).unwrap().0).is_err());
    let region = FarRegionCoord::of(a);
    let bytes = coverage.build_region(region, flat).unwrap();
    let index = index(&coverage, region, &bytes);
    assert!(h.pin_region(&index).is_err());
    assert_eq!(
        tile.leaf().unwrap(),
        &index
            .decode_chunk(a, slice(&bytes, index.entry(a).unwrap().range.clone()))
            .unwrap()
    );
    let mut successor = FarHierarchy::begin_snapshot(&coverage, &[[1.; 3]; 2]).unwrap();
    let reused = successor
        .source_leaf(a, Some(&tile), identity, |_| panic!("unexpected decode"))
        .unwrap();
    assert!(!Arc::ptr_eq(reused.revision(), tile.revision()));
    assert_eq!(reused.leaf(), tile.leaf());
    assert_ne!(reused.rgba(), tile.rgba());
    let stale = |n| {
        let mut s = identity(n)?;
        if n == b {
            s.content_hash[0] ^= 1;
        }
        Ok(s)
    };
    assert!(successor.source_leaf(a, Some(&tile), stale, read).is_err());
    let mut unpinned = FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).unwrap();
    assert!(unpinned.source_leaf(a, Some(&tile), stale, read).is_err());
    assert!(unpinned.validate_source(&flat(a).unwrap().0).is_err());
    let removed = desc(&[a, outside]);
    let sparse = TerrainCoverage::new(&removed).unwrap();
    let mut h = FarHierarchy::begin_snapshot(&sparse, &[[0.; 3]; 2]).unwrap();
    let mut reads = 0;
    h.source_leaf(a, Some(&tile), identity, |n| {
        reads += 1;
        read(n)
    })
    .unwrap();
    assert_eq!(reads, 1);
}

#[test]
fn source_parent_reuse_checks_revision_coverage_materials_and_diagonal_halo() {
    use engine_terrain::{FarHierarchy, FarTileKey, TerrainFarSource};
    use std::sync::Arc;

    let leaf = c(-1, -1);
    let diagonal = c(0, 0);
    let remote = c(10, 10);
    let sources = |n| {
        assert_ne!(n, remote);
        let (chunk, file_len) = flat(n).unwrap();
        TerrainFarSource {
            file_len,
            content_hash: chunk.content_hash(),
        }
    };
    let d = desc(&[leaf, diagonal, remote]);
    let coverage = TerrainCoverage::new(&d).unwrap();
    let begin = || FarHierarchy::begin_snapshot(&coverage, &[[0.; 3]; 2]).unwrap();
    let mut original = begin();
    let mut page = original
        .source_leaf(leaf, None, |n| Ok(sources(n)), |n| Ok(Arc::new(flat(n)?.0)))
        .unwrap();
    for level in 1..=4 {
        page = original
            .parent(
                FarTileKey::of(leaf, level).unwrap(),
                [None, None, None, Some(&page)],
            )
            .unwrap();
    }
    let mut next = begin();
    assert!(
        next.try_reuse_parent(&original, &page, |_| None)
            .unwrap()
            .is_none()
    );
    assert!(
        next.try_reuse_parent(&original, &page, |n| {
            let mut s = sources(n);
            if n == diagonal {
                s.content_hash[31] ^= 1;
            }
            Some(s)
        })
        .unwrap()
        .is_none()
    );
    assert!(next.validate_source(&flat(leaf).unwrap().0).is_err());
    let carried = next
        .try_reuse_parent(&original, &page, |n| Some(sources(n)))
        .unwrap()
        .unwrap();
    assert!(!Arc::ptr_eq(carried.revision(), page.revision()));
    assert!(Arc::ptr_eq(carried.revision(), next.revision()));
    assert_eq!(carried.rows(), page.rows());
    assert_eq!(carried.normals(), page.normals());
    assert_eq!(carried.heights(), page.heights());
    assert_eq!(carried.rgba(), page.rgba());
    next.validate_source(&flat(diagonal).unwrap().0).unwrap();
    let mut foreign = begin();
    assert!(
        foreign
            .try_reuse_parent(&next, &page, |n| Some(sources(n)))
            .is_err()
    );
    let mut tinted = FarHierarchy::begin_snapshot(&coverage, &[[1.; 3]; 2]).unwrap();
    assert!(
        tinted
            .try_reuse_parent(&original, &page, |n| Some(sources(n)))
            .unwrap()
            .is_none()
    );
    for coords in [
        vec![leaf],
        vec![leaf, diagonal, c(-16, -16)],
        vec![leaf, diagonal, c(-2, 0)],
    ] {
        let changed = TerrainCoverage::owned(desc(&coords)).unwrap();
        let mut other = FarHierarchy::begin_snapshot(&changed, &[[0.; 3]; 2]).unwrap();
        assert!(
            other
                .try_reuse_parent(&original, &page, |n| Some(sources(n)))
                .unwrap()
                .is_none()
        );
    }
}
