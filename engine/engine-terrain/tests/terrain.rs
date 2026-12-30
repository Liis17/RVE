use engine_terrain::{
    ChunkCoord, FoliageCell, GridRect, Terrain, TerrainChunk, TerrainDesc, TerrainError,
    TerrainFoliageType, TerrainLayer,
};
use glam::DVec3;

fn descriptor(coords: &[ChunkCoord], layer_count: u8) -> TerrainDesc {
    let mut desc = TerrainDesc::new(
        (0..layer_count)
            .map(|id| TerrainLayer::new(id, format!("Layer {id}"), format!("textures/{id}.png")))
            .collect(),
    );
    desc.chunks = coords.to_vec();
    desc.foliage_types = vec![TerrainFoliageType::new(7, "Reeds")];
    desc
}

fn terrain(coords: &[ChunkCoord], layer_count: u8) -> Terrain {
    Terrain::new(descriptor(coords, layer_count)).unwrap()
}

fn rect(min_x: i64, min_z: i64, max_x: i64, max_z: i64) -> GridRect {
    GridRect::new(min_x, min_z, max_x, max_z)
}

#[test]
fn replace_chunks_restores_shared_vertices_atomically() {
    let coords = [ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)];
    let mut edited = terrain(&coords, 2);
    let before = edited.clone();
    edited.write_heights_q(rect(0, 10, 1, 11), &[100]).unwrap();
    let after = edited.clone();
    let snapshots = before.chunks().map(|(_, chunk)| chunk.clone()).collect();
    edited.replace_chunks(snapshots).unwrap();
    assert_eq!(edited, before);
    edited
        .replace_chunks(after.chunks().map(|(_, chunk)| chunk.clone()).collect())
        .unwrap();
    for coord in coords {
        assert_eq!(
            edited.chunk(coord).unwrap().encode().unwrap(),
            after.chunk(coord).unwrap().encode().unwrap()
        );
    }
}

#[test]
fn replace_chunks_rejects_invalid_batches_without_partial_changes() {
    let west = ChunkCoord::new(-1, 0);
    let east = ChunkCoord::new(0, 0);
    let mut edited = terrain(&[west, east], 1);
    let before = edited.clone();
    let mut valid = edited.chunk(west).unwrap().clone();
    valid.set_height_q(10, 10, 50).unwrap();
    let mut seam = edited.chunk(east).unwrap().clone();
    seam.set_height_q(0, 10, 1).unwrap();
    let unknown_layer = TerrainChunk::new(east, 9).unwrap();
    let missing = TerrainChunk::new(ChunkCoord::new(10, 10), 0).unwrap();
    let mut foliage = edited.chunk(east).unwrap().clone();
    foliage
        .set_foliage(
            1,
            1,
            FoliageCell {
                type_id: 99,
                density: 10,
            },
        )
        .unwrap();
    for invalid in [seam, unknown_layer, missing, foliage, valid.clone()] {
        assert!(edited.replace_chunks(vec![valid.clone(), invalid]).is_err());
        assert_eq!(edited, before);
    }
    edited.replace_chunks(Vec::new()).unwrap();
    assert_eq!(edited, before);
}

#[test]
fn remove_foliage_type_clears_only_its_cells_and_preserves_validity() {
    let coords = [ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)];
    let mut desc = descriptor(&coords, 1);
    desc.foliage_types.push(TerrainFoliageType::new(8, "Grass"));
    let mut edited = Terrain::new(desc).unwrap();
    let reeds = FoliageCell {
        type_id: 7,
        density: 200,
    };
    let grass = FoliageCell {
        type_id: 8,
        density: 100,
    };
    edited.set_foliage(-1, 1, reeds).unwrap();
    edited.set_foliage(0, 1, reeds).unwrap();
    edited.set_foliage(1, 1, grass).unwrap();
    let before = edited.clone();
    assert_eq!(
        edited.remove_foliage_type(99),
        Err(TerrainError::UnknownFoliageTypeId(99))
    );
    assert_eq!(edited, before);
    edited.remove_foliage_type(7).unwrap();
    assert!(edited.desc().foliage_type(7).is_none());
    assert_eq!(edited.foliage_at(-1, 1), Some(FoliageCell::EMPTY));
    assert_eq!(edited.foliage_at(0, 1), Some(FoliageCell::EMPTY));
    assert_eq!(edited.foliage_at(1, 1), Some(grass));
    assert_eq!(
        Terrain::from_parts(
            edited.desc().clone(),
            edited.chunks().map(|(_, chunk)| chunk.clone()).collect()
        )
        .unwrap(),
        edited
    );
    edited.remove_foliage_type(8).unwrap();
    assert!(edited.desc().foliage_types.is_empty());
}

#[test]
fn insert_chunk_restores_saved_data_and_rejects_mismatched_seams_atomically() {
    let west = ChunkCoord::new(-1, 0);
    let east = ChunkCoord::new(0, 0);
    let original = terrain(&[west, east], 2);
    let saved = original.chunk(east).unwrap().clone();
    let mut removed = original.clone();
    removed.remove_chunk(east).unwrap();
    removed.insert_chunk(saved).unwrap();
    assert_eq!(removed, original);

    let mut mismatched = TerrainChunk::new(east, 0).unwrap();
    mismatched.set_height_q(0, 10, 1).unwrap();
    let mut terrain = terrain(&[west], 1);
    let before = terrain.clone();
    assert_eq!(
        terrain.insert_chunk(mismatched),
        Err(TerrainError::SeamMismatch { a: west, b: east })
    );
    assert_eq!(terrain, before);
}

#[test]
fn terrain_layer_edits_validate_and_redistribute_removed_weights() {
    let mut edited = terrain(&[ChunkCoord::new(0, 0)], 2);
    edited
        .add_layer(TerrainLayer::new(2, "Rock", "textures/rock.png"))
        .unwrap();
    let mut updated = TerrainLayer::new(2, "Rock Detail", "textures/rock-detail.png");
    updated.height = Some("textures/rock-height.png".into());
    updated.roughness = 0.6;
    edited.set_layer(updated.clone()).unwrap();
    assert_eq!(edited.desc().layer(2), Some(&updated));

    let before_duplicate = edited.clone();
    assert!(matches!(
        edited.add_layer(TerrainLayer::new(2, "Duplicate", "textures/duplicate.png")),
        Err(TerrainError::InvalidManifest(_))
    ));
    assert_eq!(edited, before_duplicate);

    edited.set_layer_weight(20, 30, 1, 64).unwrap();
    edited.set_layer_weight(20, 30, 2, 64).unwrap();
    edited.remove_layer(0).unwrap();
    assert!(edited.desc().layer(0).is_none());
    let chunk = edited.chunk(ChunkCoord::new(0, 0)).unwrap();
    assert!(!chunk.palette().contains(&0));
    assert_eq!(
        (0..3)
            .map(|layer_id| u16::from(chunk.layer_weight(20, 30, layer_id).unwrap()))
            .sum::<u16>(),
        255
    );
    assert_eq!(chunk.layer_weight(50, 50, 1), Some(255));

    let mut only_layer = terrain(&[ChunkCoord::new(0, 0)], 1);
    let before_last = only_layer.clone();
    assert!(matches!(
        only_layer.remove_layer(0),
        Err(TerrainError::InvalidManifest(_))
    ));
    assert_eq!(only_layer, before_last);
}

#[test]
fn terrain_raycast_hits_both_cell_triangles_and_misses_unloaded_cells() {
    let mut terrain = terrain(&[ChunkCoord::new(0, 0)], 1);
    terrain
        .write_heights_q(rect(0, 0, 2, 2), &[0, 10, 20, 30])
        .unwrap();

    for (x, z) in [(0.75, 0.25), (0.25, 0.75)] {
        let height = terrain.height_at(x, z).unwrap();
        let origin = DVec3::new(x, height + 10.0, z);
        let (t, point) = terrain
            .raycast(origin, DVec3::NEG_Y, 20.0)
            .expect("vertical ray should hit the terrain");
        assert!((t - 10.0).abs() < 1e-9);
        assert!((point.y - height).abs() < 1e-9);
    }

    assert_eq!(
        terrain.raycast(DVec3::new(300.0, 10.0, 10.0), DVec3::NEG_Y, 20.0),
        None
    );
}

#[test]
fn terrain_raycast_returns_none_for_a_ray_beyond_the_loaded_extent() {
    let terrain = terrain(&[ChunkCoord::new(0, 0)], 1);

    assert_eq!(
        terrain.raycast(
            DVec3::new(300.0, 1.0, 300.0),
            DVec3::new(1.0, 0.0, 0.0),
            1e12
        ),
        None
    );
}

#[test]
fn terrain_raycast_hits_when_the_ray_enters_the_loaded_extent() {
    let terrain = terrain(&[ChunkCoord::new(0, 0)], 1);

    let (t, point) = terrain
        .raycast(
            DVec3::new(-2.0, 2.5, 10.5),
            DVec3::new(0.9, -0.5, 0.0),
            10.0,
        )
        .expect("the ray enters the loaded chunk and hits its surface");

    assert!((t - 5.0).abs() < 1e-9);
    assert!((point.x - 2.5).abs() < 1e-9);
    assert!(point.y.abs() < 1e-9);
}

#[test]
fn terrain_raycast_skips_sparse_chunk_gaps_and_still_hits_distant_chunks() {
    let far_chunk_x = 1_000_000_000;
    let far_chunk_start = f64::from(far_chunk_x) * 256.0;
    let terrain = terrain(&[ChunkCoord::new(0, 0), ChunkCoord::new(far_chunk_x, 0)], 1);
    let hit_t = far_chunk_start + 100.0 - 300.0;
    let (sender, receiver) = std::sync::mpsc::channel();

    std::thread::spawn(move || {
        let hit = terrain.raycast(
            DVec3::new(300.0, hit_t * 1e-9, 10.0),
            DVec3::new(1.0, -1e-9, 0.0),
            1e12,
        );
        let miss = terrain.raycast(
            DVec3::new(300.0, 1.0, 10.0),
            DVec3::new(1.0, 0.0, 0.0),
            1e12,
        );
        sender.send((hit, miss)).unwrap();
    });

    let (hit, miss) = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("sparse raycasts should finish quickly");
    let (hit_t, point) = hit.expect("ray should hit the far loaded chunk");
    assert!((hit_t - (far_chunk_start + 100.0 - 300.0)).abs() < 1e-4);
    assert!((point.x - (far_chunk_start + 100.0)).abs() < 1e-4);
    assert_eq!(miss, None);
}

#[test]
fn terrain_raycast_handles_chunk_edges_negative_coordinates_and_horizontal_dda() {
    let mut terrain = terrain(&[ChunkCoord::new(-1, -1), ChunkCoord::new(0, -1)], 1);
    terrain
        .write_heights_q(rect(0, -256, 1, -254), &[64, 64])
        .unwrap();
    let edge_height = terrain.height_at(0.0, -255.5).unwrap();
    let (edge_t, edge_point) = terrain
        .raycast(
            DVec3::new(0.0, edge_height + 5.0, -255.5),
            DVec3::NEG_Y,
            10.0,
        )
        .unwrap();
    assert!((edge_t - 5.0).abs() < 1e-9);
    assert!((edge_point.y - edge_height).abs() < 1e-9);

    let hit = terrain
        .raycast(
            DVec3::new(-2.0, 2.0, -255.5),
            DVec3::new(1.0, -0.5, 0.0),
            20.0,
        )
        .unwrap();
    assert!(hit.0 > 0.0);
    assert!((hit.1.x - 0.0).abs() < 1e-8);
}

#[test]
fn new_terrain_uses_the_smallest_layer_and_from_parts_checks_manifest_and_seams() {
    let left = ChunkCoord::new(-1, 0);
    let right = ChunkCoord::new(0, 0);
    let desc = descriptor(&[left, right], 3);
    let terrain = Terrain::new(desc.clone()).unwrap();
    assert_eq!(
        terrain.chunk(left).unwrap().layer_weight(12, 23, 0),
        Some(255)
    );
    assert_eq!(
        terrain.chunk(left).unwrap().layer_weight(12, 23, 1),
        Some(0)
    );

    let missing = Terrain::from_parts(desc.clone(), vec![TerrainChunk::new(left, 0).unwrap()]);
    assert_eq!(missing.unwrap_err(), TerrainError::ChunkMissing(right));

    let mut mismatched = TerrainChunk::new(right, 0).unwrap();
    mismatched.set_height_q(0, 100, 1).unwrap();
    assert_eq!(
        Terrain::from_parts(
            desc.clone(),
            vec![TerrainChunk::new(left, 0).unwrap(), mismatched]
        )
        .unwrap_err(),
        TerrainError::SeamMismatch { a: left, b: right }
    );

    let extra = TerrainChunk::new(ChunkCoord::new(4, 4), 0).unwrap();
    assert_eq!(
        Terrain::from_parts(desc, vec![TerrainChunk::new(left, 0).unwrap(), extra]).unwrap_err(),
        TerrainError::ChunkNotDeclared(ChunkCoord::new(4, 4))
    );
}

#[test]
fn from_parts_rejects_weight_and_diagonal_corner_seam_mismatches() {
    let west = ChunkCoord::new(-1, 0);
    let east = ChunkCoord::new(0, 0);
    let mut west_chunk = TerrainChunk::new(west, 0).unwrap();
    let east_chunk = TerrainChunk::new(east, 0).unwrap();
    west_chunk.set_layer_weight(256, 100, 1, 64).unwrap();
    assert_eq!(
        Terrain::from_parts(descriptor(&[west, east], 2), vec![west_chunk, east_chunk])
            .unwrap_err(),
        TerrainError::SeamMismatch { a: west, b: east }
    );

    let diagonal = ChunkCoord::new(-1, -1);
    let target = ChunkCoord::new(0, 0);
    let mut diagonal_chunk = TerrainChunk::new(diagonal, 0).unwrap();
    let target_chunk = TerrainChunk::new(target, 0).unwrap();
    diagonal_chunk.set_height_q(256, 256, 1).unwrap();
    assert_eq!(
        Terrain::from_parts(
            descriptor(&[diagonal, target], 1),
            vec![diagonal_chunk, target_chunk]
        )
        .unwrap_err(),
        TerrainError::SeamMismatch {
            a: diagonal,
            b: target
        }
    );
}

#[test]
fn region_writes_update_all_two_and_four_chunk_vertex_copies() {
    let coords = [
        ChunkCoord::new(-1, -1),
        ChunkCoord::new(0, -1),
        ChunkCoord::new(-1, 0),
        ChunkCoord::new(0, 0),
    ];
    let mut terrain = terrain(&coords, 2);
    terrain.write_heights_q(rect(0, 0, 1, 1), &[300]).unwrap();
    terrain
        .write_layer_weights(rect(0, 0, 1, 1), 1, &[64])
        .unwrap();

    for (coord, x, z) in [
        (ChunkCoord::new(-1, -1), 256, 256),
        (ChunkCoord::new(0, -1), 0, 256),
        (ChunkCoord::new(-1, 0), 256, 0),
        (ChunkCoord::new(0, 0), 0, 0),
    ] {
        let chunk = terrain.chunk(coord).unwrap();
        assert_eq!(chunk.height_q(x, z), Some(300));
        assert_eq!(chunk.layer_weight(x, z, 0), Some(191));
        assert_eq!(chunk.layer_weight(x, z, 1), Some(64));
    }

    terrain
        .set_foliage(
            0,
            0,
            FoliageCell {
                type_id: 7,
                density: 90,
            },
        )
        .unwrap();
    assert_eq!(
        terrain.foliage_at(0, 0),
        Some(FoliageCell {
            type_id: 7,
            density: 90
        })
    );
}

#[test]
fn global_layer_weights_match_across_a_seam_with_different_palettes() {
    let left = ChunkCoord::new(-1, 0);
    let right = ChunkCoord::new(0, 0);
    let desc = descriptor(&[left, right], 4);
    let mut west = TerrainChunk::new(left, 0).unwrap();
    west.set_layer_weight(256, 100, 1, 1).unwrap();
    west.set_layer_weight(256, 100, 2, 1).unwrap();
    let mut east = TerrainChunk::new(right, 0).unwrap();
    east.set_layer_weight(0, 100, 2, 1).unwrap();
    east.set_layer_weight(0, 100, 1, 1).unwrap();
    assert_ne!(west.palette(), east.palette());

    let mut terrain = Terrain::from_parts(desc, vec![west, east]).unwrap();
    assert_eq!(terrain.layer_weight_at(0, 100, 0), Some(253));
    assert_eq!(terrain.layer_weight_at(0, 100, 1), Some(1));
    assert_eq!(terrain.layer_weight_at(0, 100, 2), Some(1));
    terrain
        .write_layer_weights(rect(0, 100, 1, 101), 0, &[254])
        .unwrap();
    assert_eq!(
        terrain.layer_weights_at(0, 100).unwrap(),
        vec![
            engine_terrain::LayerWeight {
                layer_id: 0,
                weight: 254
            },
            engine_terrain::LayerWeight {
                layer_id: 2,
                weight: 1
            },
        ]
    );
    assert_eq!(
        terrain.chunk(left).unwrap().layer_weight(256, 100, 2),
        Some(1)
    );
    assert_eq!(
        terrain.chunk(right).unwrap().layer_weight(0, 100, 2),
        Some(1)
    );
}

#[test]
fn region_height_write_is_atomic_when_the_fourth_chunk_exceeds_its_span() {
    let coords = [
        ChunkCoord::new(-1, -1),
        ChunkCoord::new(0, -1),
        ChunkCoord::new(-1, 0),
        ChunkCoord::new(0, 0),
    ];
    let mut terrain = terrain(&coords, 1);
    terrain.set_height_q(200, 200, u16::MAX as i64).unwrap();
    let before = terrain.clone();

    assert_eq!(
        terrain.write_heights_q(rect(0, 0, 1, 1), &[-1]),
        Err(TerrainError::HeightSpanExceeded)
    );
    assert_eq!(terrain, before);
}

#[test]
fn region_reads_and_writes_leave_holes_as_none() {
    let coords = [ChunkCoord::new(-1, 0), ChunkCoord::new(1, 0)];
    let mut terrain = terrain(&coords, 1);
    terrain
        .write_heights_q(rect(0, 0, 2, 1), &[12, 14])
        .unwrap();
    assert_eq!(
        terrain.read_heights_q(rect(0, 0, 2, 1)).unwrap(),
        vec![Some(12), None]
    );
    assert_eq!(terrain.height_q_at(256, 0), Some(0));
    assert_eq!(
        terrain.read_foliage(rect(0, 0, 2, 1)).unwrap(),
        vec![None, None]
    );
}

#[test]
fn empty_regions_return_before_reading_or_validating_payloads() {
    let mut terrain = terrain(&[ChunkCoord::new(0, 0)], 1);
    let empty_width = rect(10, 10, 10, 11);
    let empty_height = rect(10, 10, 11, 10);

    assert!(terrain.read_heights_q(empty_width).unwrap().is_empty());
    assert!(terrain.read_layer_weights(empty_width).unwrap().is_empty());
    assert!(terrain.read_foliage(empty_width).unwrap().is_empty());
    assert!(terrain.read_heights_q(empty_height).unwrap().is_empty());

    terrain.write_heights_q(empty_width, &[]).unwrap();
    terrain.write_heights_meters(empty_width, &[]).unwrap();
    terrain
        .write_layer_weights(empty_width, u8::MAX, &[])
        .unwrap();
    terrain.write_foliage(empty_width, &[]).unwrap();
}

#[test]
fn add_chunk_copies_one_neighbor_edge_and_two_neighbors_corner() {
    let west = ChunkCoord::new(-1, 0);
    let mut one_neighbor = terrain(&[west], 2);
    let edge_heights = (0..=256).map(|z| 100 + z).collect::<Vec<_>>();
    let edge_weights = (0..=256)
        .map(|z| if z % 2 == 0 { 64 } else { 192 })
        .collect::<Vec<_>>();
    one_neighbor
        .write_heights_q(rect(0, 0, 1, 257), &edge_heights)
        .unwrap();
    one_neighbor
        .write_layer_weights(rect(0, 0, 1, 257), 1, &edge_weights)
        .unwrap();
    one_neighbor.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    let grown = one_neighbor.chunk(ChunkCoord::new(0, 0)).unwrap();
    let source = one_neighbor.chunk(west).unwrap();
    for z in 0..=256 {
        assert_eq!(grown.height_q(0, z), Some(100 + z as i64));
        assert_eq!(one_neighbor.height_q_at(0, z as i64), Some(100 + z as i64));
        assert_eq!(grown.layer_weight(0, z, 0), source.layer_weight(256, z, 0));
        assert_eq!(grown.layer_weight(0, z, 1), source.layer_weight(256, z, 1));
    }

    let west = ChunkCoord::new(-1, 0);
    let south = ChunkCoord::new(0, -1);
    let mut two_neighbors = terrain(&[west, south], 1);
    two_neighbors.set_height_q(0, 0, 777).unwrap();
    two_neighbors.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    assert_eq!(
        two_neighbors
            .chunk(ChunkCoord::new(0, 0))
            .unwrap()
            .height_q(0, 0),
        Some(777)
    );
    assert_eq!(
        two_neighbors.chunk(west).unwrap().height_q(256, 0),
        Some(777)
    );
    assert_eq!(
        two_neighbors.chunk(south).unwrap().height_q(0, 256),
        Some(777)
    );
}

#[test]
fn add_chunk_extends_a_single_west_neighbor_across_the_new_chunk() {
    let west = ChunkCoord::new(-1, 0);
    let mut west_chunk = TerrainChunk::new(west, 0).unwrap();
    west_chunk
        .replace_heights_q(&vec![128_000; 257 * 257])
        .unwrap();
    let mut terrain = Terrain::from_parts(descriptor(&[west], 1), vec![west_chunk]).unwrap();

    terrain.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    let grown = terrain.chunk(ChunkCoord::new(0, 0)).unwrap();
    for z in 0..=256 {
        for x in 0..=256 {
            assert_eq!(grown.height_q(x, z), Some(128_000));
        }
    }
}

#[test]
fn add_chunk_extrapolates_a_diagonal_only_neighbor() {
    let diagonal = ChunkCoord::new(-1, -1);
    let mut terrain = terrain(&[diagonal], 1);
    terrain.write_heights_q(rect(0, 0, 1, 1), &[9_000]).unwrap();

    terrain.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    let grown = terrain.chunk(ChunkCoord::new(0, 0)).unwrap();
    for z in 0..=256 {
        for x in 0..=256 {
            assert_eq!(grown.height_q(x, z), Some(9_000));
        }
    }
}

#[test]
fn add_chunk_copies_all_four_edges_and_diagonal_corner_and_fills_coons_patch() {
    let coords = [
        ChunkCoord::new(-1, 0),
        ChunkCoord::new(1, 0),
        ChunkCoord::new(0, -1),
        ChunkCoord::new(0, 1),
        ChunkCoord::new(1, 1),
    ];
    let mut terrain = terrain(&coords, 1);
    for z in 0..=256_i64 {
        terrain.set_height_q(0, z, 1_000 + 2 * z).unwrap();
        terrain.set_height_q(256, z, 1_256 + 2 * z).unwrap();
    }
    for x in 0..=256_i64 {
        terrain.set_height_q(x, 0, 1_000 + x).unwrap();
        terrain.set_height_q(x, 256, 1_512 + x).unwrap();
    }
    let old_corner = terrain.height_q_at(256, 256).unwrap();
    terrain.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    let grown = terrain.chunk(ChunkCoord::new(0, 0)).unwrap();

    for i in 0..=256 {
        assert_eq!(grown.height_q(0, i), terrain.height_q_at(0, i as i64));
        assert_eq!(grown.height_q(256, i), terrain.height_q_at(256, i as i64));
        assert_eq!(grown.height_q(i, 0), terrain.height_q_at(i as i64, 0));
        assert_eq!(grown.height_q(i, 256), terrain.height_q_at(i as i64, 256));
    }
    assert_eq!(grown.height_q(256, 256), Some(old_corner));
    assert_eq!(grown.height_q(128, 128), Some(1_384));
}

#[test]
fn add_chunk_uses_only_nonzero_source_layers_and_rejects_nine_actual_layers() {
    let west = ChunkCoord::new(-1, 0);
    let east = ChunkCoord::new(1, 0);
    let desc = descriptor(&[west, east], 9);
    let mut west_chunk = TerrainChunk::new(west, 1).unwrap();
    let east_chunk = TerrainChunk::new(east, 1).unwrap();
    for id in 1..=8 {
        west_chunk
            .set_layer_weight(256, id as usize, id, 255)
            .unwrap();
    }
    let mut loaded = Terrain::from_parts(desc.clone(), vec![west_chunk, east_chunk]).unwrap();
    loaded.add_chunk(ChunkCoord::new(0, 0)).unwrap();
    let palette = loaded
        .chunk(ChunkCoord::new(0, 0))
        .unwrap()
        .palette()
        .iter()
        .copied()
        .filter(|id| *id != u8::MAX)
        .collect::<Vec<_>>();
    assert_eq!(palette, (1..=8).collect::<Vec<_>>());

    let mut west_chunk = TerrainChunk::new(west, 0).unwrap();
    let mut east_chunk = TerrainChunk::new(east, 1).unwrap();
    for id in 0..=7 {
        west_chunk
            .set_layer_weight(256, id as usize, id, 255)
            .unwrap();
    }
    east_chunk.set_layer_weight(0, 8, 8, 255).unwrap();
    let mut loaded = Terrain::from_parts(desc, vec![west_chunk, east_chunk]).unwrap();
    let before = loaded.clone();
    assert_eq!(
        loaded.add_chunk(ChunkCoord::new(0, 0)),
        Err(TerrainError::LayerPaletteFull)
    );
    assert_eq!(loaded, before);

    let mut exists = terrain(&[west], 1);
    let before = exists.clone();
    assert_eq!(exists.add_chunk(west), Err(TerrainError::ChunkExists(west)));
    assert_eq!(exists, before);
}

#[test]
fn remove_chunk_does_not_modify_a_neighbor() {
    let west = ChunkCoord::new(-1, 0);
    let east = ChunkCoord::new(0, 0);
    let mut terrain = terrain(&[west, east], 1);
    terrain.set_height_q(0, 20, 55).unwrap();
    let neighbor = terrain.chunk(west).unwrap().clone();
    terrain.remove_chunk(east).unwrap();
    assert_eq!(terrain.chunk(west), Some(&neighbor));
    assert_eq!(terrain.desc().chunks, [west]);
    assert_eq!(
        terrain.remove_chunk(east),
        Err(TerrainError::ChunkMissing(east))
    );
}

#[test]
fn height_sampling_uses_the_specified_two_triangles_and_returns_face_normals() {
    let mut terrain = terrain(&[ChunkCoord::new(0, 0)], 1);
    terrain
        .write_heights_q(rect(0, 0, 2, 2), &[0, 10, 0, 0])
        .unwrap();
    let step = terrain.desc().height_step;
    assert_eq!(terrain.height_at(0.0, 0.0), Some(0.0));
    assert_eq!(terrain.height_at(1.0, 0.0), Some(10.0 * step));
    assert_eq!(terrain.height_at(0.75, 0.25), Some(5.0 * step));
    assert_eq!(terrain.height_at(0.25, 0.75), Some(0.0));
    assert_eq!(terrain.height_at(0.5, 0.5), Some(0.0));
    let normal_a = terrain.normal_at(0.75, 0.25).unwrap();
    let normal_b = terrain.normal_at(0.25, 0.75).unwrap();
    assert!(normal_a.y > 0.0);
    assert!(normal_b.y > 0.0);
    assert_ne!(normal_a, normal_b);
    assert!(terrain.normal_at(256.0, 256.0).is_some());
    assert_eq!(terrain.height_at(257.0, 100.0), None);
    assert_eq!(terrain.normal_at(257.0, 100.0), None);
}

#[test]
fn sampling_on_the_diagonal_uses_h00_and_h11_when_they_differ() {
    let mut terrain = terrain(&[ChunkCoord::new(0, 0)], 1);
    terrain
        .write_heights_q(rect(10, 10, 12, 12), &[2, 10, 20, 30])
        .unwrap();

    assert_eq!(
        terrain.height_at(10.5, 10.5),
        Some(16.0 * terrain.desc().height_step)
    );
}

#[test]
fn sampling_is_continuous_across_chunk_edges_and_outside_regions_are_none() {
    let mut terrain = terrain(&[ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)], 1);
    let edge = (0..=256_i64).map(|z| z * z / 2).collect::<Vec<_>>();
    terrain.write_heights_q(rect(0, 0, 1, 257), &edge).unwrap();
    let z = 100.25;
    let left = terrain.height_at(-1e-8, z).unwrap();
    let at_edge = terrain.height_at(0.0, z).unwrap();
    let right = terrain.height_at(1e-8, z).unwrap();
    assert!((left - at_edge).abs() < 1e-6);
    assert!((right - at_edge).abs() < 1e-6);
    assert!(terrain.normal_at(0.0, z).is_some());
    assert_eq!(terrain.height_at(1000.0, 1000.0), None);
    assert_eq!(terrain.normal_at(1000.0, 1000.0), None);
}

#[test]
fn one_page_raycast_matches_grid_at_seams_and_signed_limits() {
    for x in [-32767, -1, 0, 32767] {
        let c = ChunkCoord::new(x, -2);
        let mut t = terrain(&[c], 1);
        t.set_height_q(i64::from(x) * 256 + 1, -511, 17).unwrap();
        for offset in [0., 0.125, 0.875, 256.] {
            let eye = DVec3::new(f64::from(x) * 256. + offset, 15., -511.5);
            let single = t.chunk(c).unwrap();
            let hit = single.raycast(t.desc(), eye, DVec3::NEG_Y, 100.);
            assert!(hit.is_some());
            assert_eq!(hit, t.raycast(eye, DVec3::NEG_Y, 100.));
            assert!(single.raycast(t.desc(), eye, DVec3::NEG_Y, 1.).is_none());
        }
    }
}
