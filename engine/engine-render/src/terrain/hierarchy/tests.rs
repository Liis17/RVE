use super::*;
use engine_core::position::WorldPosition;

fn view(x: f32, z: f32) -> TerrainView {
    TerrainView {
        camera: [x, 0., z],
        origin: [0.; 3].into(),
        cell_size: 1.,
        height_step: 0.125,
        lod_base_distance: 64.,
        height_above_terrain: 0.,
    }
}

fn page(rows: [u16; 16]) -> Arc<Page> {
    Arc::new(Page {
        rows,
        range: [-1, 1],
        heights: vec![0; 65 * 65].into(),
        table: Default::default(),
    })
}

fn forest(coords: impl IntoIterator<Item = [i32; 2]>) -> Pages {
    let mut rows = BTreeMap::new();
    for coord in coords {
        for level in 0..=4 {
            let k = Key::at(coord, level);
            let [x, z] = k.origin();
            rows.entry(k).or_insert([0; 16])[(coord[1] - z) as usize] |= 1 << (coord[0] - x);
        }
    }
    rows.into_iter().map(|(k, r)| (k, page(r))).collect()
}

fn select_world(pages: &Pages, view: TerrainView, cap: usize) -> Cut {
    cut(Query {
        pages,
        view,
        cap,
        full: &BTreeSet::new(),
        history: &BTreeSet::new(),
    })
}

#[test]
fn partial_pages_preserve_the_parent_then_refine_together_and_use_hysteresis() {
    let a = [0, 0];
    let b = [1, 0];
    let mut pages = forest([a, b]);
    let leaf = pages.remove(&Key::at(b, 0)).unwrap();
    let full = BTreeSet::from([a, b]);
    let first = cut(Query {
        pages: &pages,
        view: view(0., 0.),
        cap: 1000,
        full: &full,
        history: &BTreeSet::new(),
    });
    assert!(first.full.is_empty() && first.blocks.iter().all(|b| b.key.level == 1));
    pages.insert(Key::at(b, 0), leaf);
    let near = cut(Query {
        pages: &pages,
        view: view(128., 0.),
        cap: 1000,
        full: &full,
        history: &BTreeSet::new(),
    });
    assert_eq!(near.full, full);
    let again = |x, history: &BTreeSet<_>| {
        cut(Query {
            pages: &pages,
            view: view(x, 0.),
            cap: 1000,
            full: &full,
            history,
        })
    };
    assert!(again(-270., &near.refined).full.contains(&a));
    assert!(!again(-270., &BTreeSet::new()).full.contains(&a));
    assert!(again(100000., &near.refined).full.is_empty());
}

#[test]
fn diagonal_coarsening_propagates_to_fixed_point_and_marks_t_contacts() {
    let mut s = Sources::new();
    for x in -16..0 {
        for z in -16..0 {
            s.insert(Key::at([x, z], 0), true);
        }
    }
    s.insert(Key::at([0, 0], 4), false);
    balance(&mut s);
    assert_eq!(owner(&s, [-1, -1]).unwrap().level, 3);
    assert_eq!(owner(&s, [-9, -9]).unwrap().level, 2);
    for (&a, &full) in &s {
        for (&b, &other_full) in &s {
            let touch = a
                .origin()
                .into_iter()
                .zip(b.origin())
                .all(|(x, y)| x <= y + (1 << b.level) && y <= x + (1 << a.level));
            if touch {
                let rank = |k: Key, f: bool| i32::from(k.level) - i32::from(f);
                assert!((rank(a, full) - rank(b, other_full)).abs() <= 1);
            }
        }
    }
    let diagonal = owner(&s, [-1, -1]).unwrap();
    assert_eq!(flags(diagonal, &s) & 128, 128);
    let k = Key::at([-1, 1], 0);
    let t = Sources::from([(k, false), (Key::at([0, 0], 1), false)]);
    assert_eq!(flags(k, &t) & 0xa2, 0xa2);
}

#[test]
fn indexed_patch_edges_and_balance_agree_with_pairwise_oracle() {
    for eye in [[0., 0.], [254., 100.], [270., 258.], [900., -710.]] {
        let mut sources = Sources::new();
        for x in -3..0 {
            for z in -2..2 {
                sources.insert(Key::at([x, z], 0), x < -1);
            }
        }
        for z in [-2, 0] {
            sources.insert(Key::at([0, z], 1), false);
        }
        let chosen = patches(&sources, view(eye[0], eye[1]), 5000, false).unwrap();
        for (k, p) in chosen.values() {
            let min = if sources[k] { 0 } else { k.level + 2 };
            assert!((min..=k.level + 4).contains(&p.level));
        }
        let mut check: Vec<_> = chosen.values().map(|(_, p)| *p).collect();
        let modes: BTreeMap<_, _> = check.iter().map(|&p| (address(p), p.edge_modes)).collect();
        balance_terrain_patches(&mut check);
        assign_terrain_edge_modes(&mut check);
        assert_eq!(modes.len(), check.len());
        for p in check {
            assert_eq!(p.edge_modes, modes[&address(p)]);
        }
    }
}

fn morphed_grid(p: TerrainPatch, grid: [u32; 2], m: f32) -> [f32; 2] {
    let m = if p.level == 8 { 0. } else { m };
    let scale = (1 << p.level) as f32;
    [0, 1].map(|i| [p.x0, p.z0][i] as f32 + (grid[i] as f32 - (grid[i] & 1) as f32 * m) * scale)
}

#[test]
fn emitted_triangles_preserve_islands_checkerboard_and_holes_after_morph() {
    let root = Key::at([-16, -16], 4);
    for rows in [
        std::array::from_fn(|i| if i % 2 == 0 { 0x5555 } else { 0xaaaa }),
        std::array::from_fn(|i| if i == 0 || i == 15 { 0x8001 } else { 0 }),
        std::array::from_fn(|i| if (3..10).contains(&i) { 0xf00f } else { 0xffff }),
    ] {
        let pages = Pages::from([(root, page(rows))]);
        for eye in [-4000., -10000., -1e6] {
            let c = select_world(&pages, view(eye, eye), 4096);
            for m in [0., 0.5, 1.] {
                let mut area = [[0f32; 16]; 16];
                for b in &c.blocks {
                    let w = 16 >> b.range;
                    for z in 0..w {
                        for x in 0..w {
                            let v = |dx, dz| {
                                morphed_grid(
                                    b.patch,
                                    [b.offset[0] + x + dx, b.offset[1] + z + dz],
                                    m,
                                )
                            };
                            for tri in [[v(0, 0), v(0, 1), v(1, 1)], [v(0, 0), v(1, 1), v(1, 0)]] {
                                let [[ax, az], [bx, bz], [cx, cz]] = tri;
                                let a = ((bz - az) * (cx - ax) - (bx - ax) * (cz - az)) * 0.5;
                                assert!(a >= 0.);
                                if a == 0. {
                                    continue;
                                }
                                let [col, row] = [0, 1].map(|i| {
                                    ((tri.iter().map(|p| p[i]).sum::<f32>() / 3. + 4096.) / 256.)
                                        as usize
                                });
                                assert_ne!(rows[row] & (1 << col), 0);
                                area[row][col] += a;
                            }
                        }
                    }
                }
                for (z, row) in area.iter().enumerate() {
                    for (x, &a) in row.iter().enumerate() {
                        assert_eq!(a, if rows[z] & (1 << x) == 0 { 0. } else { 65536. });
                    }
                }
            }
        }
    }
}

#[test]
fn checkerboard_budget_keeps_nearest_whole_root_for_both_cameras() {
    let rows = std::array::from_fn(|i| if i % 2 == 0 { 0xaaaa } else { 0x5555 });
    let a = Key::at([0, 0], 4);
    let b = Key::at([16, 0], 4);
    let pages = Pages::from([(a, page(rows)), (b, page(rows))]);
    for (x, k) in [(0., a), (8100., b)] {
        let c = select_world(&pages, view(x, 0.), 128);
        assert_eq!(c.stats.dropped_roots, 1);
        assert_eq!(c.blocks.len(), 128);
        assert!(
            c.blocks
                .iter()
                .all(|block| block.key == k && block.patch.level == 8)
        );
        assert!(select_world(&pages, view(x, 0.), 127).blocks.is_empty());
    }
}

#[test]
fn shared_edges_have_identical_position_bits_at_every_source_transition() {
    for offset in [-1e7, 1e7] {
        let world = WorldPosition::from_meters([offset, 0., -offset]).unwrap();
        let origin = TerrainOrigin::new(
            WorldPoint::Exact(world),
            ViewOrigin::around(world),
            [0.; 3],
            0.3,
            0.01,
        )
        .unwrap();
        for rank in 0u8..=4 {
            let mut s = Sources::new();
            let fine = Key::at([-1, 0], rank.saturating_sub(1));
            let coarse = Key::at([0, 0], rank);
            s.insert(fine, rank == 0);
            s.insert(coarse, false);
            let v = TerrainView {
                origin,
                cell_size: 0.3,
                ..view(origin.base[0], origin.base[2])
            };
            let leaves = patches(&s, v, 4096, false).unwrap();
            // Build two independently addressed edge arrays. The fine source
            // contains intermediate heights absent from the coarse grid.
            let spacing = if rank == 0 { 1 } else { 4 << fine.level };
            let fine_edge: Vec<_> = (0..=(256 << fine.level) / spacing)
                .map(|i| {
                    if rank < 2 {
                        -12000 + (i * 781) % 24001
                    } else if i % 4 == 0 {
                        i32::MAX
                    } else {
                        i32::MIN
                    }
                })
                .collect();
            let stride = (4 << rank) / spacing;
            let coarse_edge: Vec<_> = fine_edge.iter().copied().step_by(stride as usize).collect();
            for factor in [0., 0.5, 1.] {
                let mut edges = [BTreeSet::new(), BTreeSet::new()];
                for (k, p) in leaves.values() {
                    let right = *k == coarse;
                    if (if right { p.x0 } else { p.x1() }) != 0 {
                        continue;
                    }
                    let edge = if right {
                        TerrainEdge::West
                    } else {
                        TerrainEdge::East
                    };
                    let (step, samples) = if right {
                        (spacing * stride, &coarse_edge)
                    } else {
                        (spacing, &fine_edge)
                    };
                    let vertex = |z: i32| {
                        assert_eq!(z % step, 0);
                        let q = samples[(z / step) as usize];
                        [
                            origin.at(0, 0, 0.3),
                            origin.at(1, q, 0.01),
                            origin.at(2, z, 0.3),
                        ]
                    };
                    for j in 0..=i32::from(p.grid_width()) {
                        let z = p.z0 + (j << p.level);
                        if z > 256 << fine.level {
                            continue;
                        }
                        let mode =
                            edge_mode(*p, edge, ((j / 4) as u8).min(p.edge_segment_count() - 1));
                        let m = match mode {
                            _ if p.level == 8 || j % 2 == 0 => 0.,
                            TerrainEdgeMode::Larger => 1.,
                            TerrainEdgeMode::Smaller => 0.,
                            _ => factor,
                        };
                        let mut pos = vertex(z);
                        if m > 0. {
                            let target = vertex(z - (1 << p.level));
                            pos = if m == 1. {
                                target
                            } else {
                                std::array::from_fn(|i| pos[i] * (1. - m) + target[i] * m)
                            };
                        }
                        edges[usize::from(right)].insert(pos.map(f32::to_bits));
                    }
                }
                assert!(!edges[0].is_empty());
                assert_eq!(edges[0], edges[1], "rank={rank}, morph={factor}");
            }
        }
    }
}

#[test]
fn hierarchy_material_samples_nested_endpoints_before_ranking_or_normal_recovery() {
    let frag = include_str!("../../../shaders/mesh.frag");
    let vert = include_str!("../../../shaders/terrain.vert");
    let position = |s: &str, needle: &str| s.find(needle).unwrap();
    assert!(
        position(frag, "encoded_normal = terrain_input")
            < position(frag, "float normal_y = sqrt(max(1.0 - dot(encoded_normal")
    );
    assert!(
        position(frag, "if (source > 1)")
            < position(
                frag,
                "uint layer = terrain_chunk_table.chunks[chunk_slot].palette"
            )
    );
    assert!(
        position(vert, "level < (hierarchy ? 8 : 4)")
            < position(vert, "target_q = terrain_height(")
    );
    assert!(frag.contains("if (b <= 0.0) return fine"));
    assert!(frag.contains("ivec2(ceil(grid)) * stride"));
    // The interior 1 in [0,1,0] must not survive on the shared edge.
    for stride in [2, 4] {
        for morph in [0f32, 0.5, 1.] {
            for f in [0.25f32, 0.5, 0.75] {
                let x = f * (1. - morph);
                let fine = 1. - (2. * x - 1.).abs();
                let mut fetches = BTreeSet::new();
                let mut sample = |i| {
                    fetches.insert(i);
                    [0., 1., 0., 1., 0.][i]
                };
                let nested = sample(0) * (1. - x) + sample(stride) * x;
                assert_eq!(nested, 0.);
                assert_eq!(fetches, BTreeSet::from([0, stride]));
                if morph < 1. {
                    assert!(fine > nested);
                }
                let weight = [1. - x, x];
                let mean = weight[0] * 0.1 + weight[1] * 0.7;
                let rgba = [0.1f32, 0.7].map(|v| {
                    srgb_to_linear(((1.055 * v.powf(1. / 2.4) - 0.055) * 255.).round() / 255.)
                });
                let coarse = rgba[1] * weight[1] + rgba[0] * weight[0];
                assert!((mean - coarse).abs() < 0.005);
            }
        }
    }
}

#[test]
fn indexed_full_and_l0_selection_matches_legacy_quarters() {
    let sources = Sources::from([(Key::at([-1, 0], 0), true), (Key::at([0, 0], 0), false)]);
    for x in [-512., -240., -0.5, 180., 840.] {
        let v = view(x, 123.);
        let mut reference = Vec::new();
        prepare_terrain_patches(
            sources
                .keys()
                .map(|k| TerrainChunkLod::new(k.coord, |c| c == [0, 0])),
            v,
            &mut reference,
        );
        let mut actual: Vec<_> = patches(&sources, v, 2048, false)
            .unwrap()
            .into_values()
            .map(|(_, p)| p)
            .collect();
        actual.sort();
        assert_eq!(actual, reference);
    }
}
