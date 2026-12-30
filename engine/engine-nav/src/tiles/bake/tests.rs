use super::*;
use std::time::Instant;

struct Plane;

impl TileSource for Plane {
    fn tiles(&self) -> Vec<[i64; 2]> {
        vec![[0, 0]]
    }

    fn collect(&self, min: DVec2, max: DVec2, output: &mut TileGeometry) {
        let corner = |x, z| DVec3::new(x, 0., z);
        let a = corner(min.x, min.y);
        let b = corner(max.x, max.y);
        output
            .surfaces
            .extend([[a, b, corner(max.x, min.y)], [a, corner(min.x, max.y), b]]);
    }
}

fn flat_tile() -> BakedTile {
    let mut tile = None;
    let source = Source::<BakeError>::Resident(&Plane);
    bake_column(
        &source,
        [0, 0],
        NavConfig::default(),
        &|| false,
        |mut value| {
            // The writer already consumed detail before stitching.
            value.detail = Vec::new();
            tile = Some(value);
            Ok(())
        },
    )
    .unwrap();
    tile.unwrap()
}

#[test]
fn two_layers_join_all_neighbors_but_never_cross_an_empty_column_or_row() {
    let mut stitcher = Stitcher::new(NavConfig::default());
    let lower = flat_tile();
    let mut upper = lower.clone();
    upper.base_y = 2000.;
    for cell in upper.borders.iter_mut().flatten() {
        cell.floor += 2000.;
        cell.ceiling += 2000.;
    }
    for z in [0, 1, 3] {
        for x in [0, 1, 3] {
            let adjacent = stitcher.begin(x, z, true);
            assert_eq!(adjacent[0].len(), if x == 1 { 2 } else { 0 });
            assert_eq!(adjacent[1].len(), if z == 1 { 2 } else { 0 });
            for tile in [&lower, &upper] {
                stitcher
                    .add(x, z, Default::default(), tile.clone(), &adjacent)
                    .unwrap();
            }
            assert!(stitcher.previous.keys().all(|&key| key > x));
        }
    }
    let index = stitcher.finish().unwrap();
    let islands: Vec<_> = index.components.iter().map(|c| c.island).collect();
    assert_eq!(&islands[0..2], &islands[8..10]);
    assert_ne!(islands[0], islands[1]);
    assert_ne!(islands[0], islands[4]);
    assert_ne!(islands[0], islands[12]);
}

#[test]
fn long_single_row_retains_one_face_independent_of_its_length() {
    let mut stitcher = Stitcher::new(NavConfig::default());
    let tile = flat_tile();
    let start = Instant::now();
    let mut peak = 0;
    for x in 0..4096 {
        let adjacent = stitcher.begin(x, 0, false);
        stitcher
            .add(x, 0, Default::default(), tile.clone(), &adjacent)
            .unwrap();
        assert!(stitcher.current.is_empty() && stitcher.previous.is_empty());
        let retained: usize = stitcher
            .right
            .iter()
            .map(|(_, face)| size_of_val(&face[..]))
            .sum();
        peak = peak.max(retained);
    }
    assert_eq!(peak, SIDE as usize * size_of::<BorderCell>());
    let index = stitcher.finish().unwrap();
    assert_eq!(index.components.last().unwrap().island, 0);
    eprintln!(
        "4096 strip stitch {:?} index={} frontier={peak}",
        start.elapsed(),
        index.memory()
    );
}

#[test]
#[ignore = "measure flat tile index up to its 64 MiB budget without writing a world"]
fn dense_4096_at_default_cell_size_reaches_index_budget() {
    let mut stitcher = Stitcher::new(NavConfig::default());
    let tile = flat_tile();
    let side = 320; // 64 * 256 metres / (256 * 0.2 metres)
    let start = Instant::now();
    for z in 0..side {
        for x in 0..side {
            let adjacent = stitcher.begin(x, z, z + 1 < side);
            match stitcher.add(x, z, Default::default(), tile.clone(), &adjacent) {
                Ok(()) => (),
                Err(BakeError::IndexTooLarge) => {
                    let index = &stitcher.index;
                    let estimate =
                        index.memory() as f64 * (side * side) as f64 / index.tiles.len() as f64;
                    eprintln!(
                        "dense 4096, default settings, repeated flat tile, {:?} rejected at {} tiles, {} decoded bytes, extrapolated {:.2} MiB",
                        start.elapsed(),
                        index.tiles.len(),
                        index.memory(),
                        estimate / 1048576.
                    );
                    assert!(estimate > MAX_INDEX_BYTES as f64);
                    return;
                }
                Err(e) => panic!("{e}"),
            }
        }
    }
    panic!("default dense 4096 should exceed 64 MiB")
}

#[test]
fn clipping_starts_one_float_outside_each_inclusive_boundary() {
    let config = NavConfig::default();
    let size = TILE_CELLS as f64 * f64::from(config.cell_size);
    let low = -CLIP_DISTANCE;
    let high = size + CLIP_DISTANCE;
    for (value, inside) in [
        (low.next_down(), false),
        (low, true),
        (high, true),
        (high.next_up(), false),
    ] {
        let wall = [
            DVec3::new(value, 0., 0.),
            DVec3::new(value, 1., 0.),
            DVec3::new(value, 0., 1.),
        ];
        for triangle in [wall, wall.map(|v| DVec3::new(v.z, v.y, v.x))] {
            let mut local = Vec::new();
            localize(&triangle, DVec3::ZERO, size, config, &mut local);
            assert_eq!(local.len(), usize::from(inside), "{triangle:?}");
        }
    }
}

#[test]
fn layer_cost_and_grid_limits_are_checked_before_large_allocations() {
    let mut tile = NavTile::default();
    tile.components.push(TileComponent {
        first_poly: 0,
        polys: 1,
        first_entry: 0,
        entries: 10000,
        first_hop: 0,
    });
    let mut costs = Vec::new();
    assert_eq!(
        connect_entries(&mut tile, &[], NavConfig::default(), &mut costs),
        Err(BakeError::IndexTooLarge)
    );
    assert_eq!(costs.capacity(), 0);
    assert!(tile.hops.is_empty());
    let mut output = std::io::Cursor::new(Vec::new());
    let config = NavConfig {
        agent_radius: f32::MAX,
        ..Default::default()
    };
    assert_eq!(
        bake_tiles(&Plane, config, [0; 32], &mut output, &|| false),
        Err(BakeError::GridTooLarge)
    );
    assert!(output.into_inner().is_empty());
}

#[test]
fn flat_tile_index_preflight_is_a_lower_bound_for_the_real_stitcher() {
    let config = NavConfig::default();
    let mut stitcher = Stitcher::new(config);
    let adjacent = stitcher.begin(0, 0, false);
    stitcher
        .add(0, 0, Default::default(), flat_tile(), &adjacent)
        .unwrap();
    assert_eq!(
        stitcher.index.memory(),
        flat_tile_index_bytes() + size_of::<u32>()
    );
    let side = 64. * 256.;
    assert_eq!(
        check_flat_tile_index(config, [side; 2]),
        Err(BakeError::IndexTooLarge)
    );
    assert!(
        check_flat_tile_index(
            NavConfig {
                cell_size: 1.,
                ..config
            },
            [side; 2]
        )
        .is_ok()
    );
    assert!(check_flat_tile_index(config, [side, 256.]).is_ok());
    assert_eq!(
        check_flat_tile_index(config, [f64::MAX; 2]),
        Err(BakeError::IndexTooLarge)
    );
}
