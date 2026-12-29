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

fn dense_roots() -> Pages {
    let all = page([u16::MAX; 16]);
    [[-1, -1], [-1, 0], [0, -1], [0, 0]]
        .map(|c| (Key::at(c, 4), all.clone()))
        .into()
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
        foliage_distance: 0.,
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
        foliage_distance: 0.,
        pages: &pages,
        view: view(0., 0.),
        cap: 1000,
        full: &full,
        history: &BTreeSet::new(),
    });
    assert!(first.full.is_empty() && first.blocks.iter().all(|b| b.key.level == 1));
    pages.insert(Key::at(b, 0), leaf);
    let near = cut(Query {
        foliage_distance: 0.,
        pages: &pages,
        view: view(128., 0.),
        cap: 1000,
        full: &full,
        history: &BTreeSet::new(),
    });
    assert_eq!(near.full, full);
    let again = |x, history: &BTreeSet<_>| {
        cut(Query {
            foliage_distance: 0.,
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
    let pages = dense_roots();
    balance(&mut s, &pages);
    assert_eq!(owner(&s, &pages, [-1, -1]).unwrap().level, 3);
    assert_eq!(owner(&s, &pages, [-9, -9]).unwrap().level, 2);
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
    let diagonal = owner(&s, &pages, [-1, -1]).unwrap();
    assert_eq!(contacts(diagonal, &s, &pages).1 & 128, 128);
    let k = Key::at([-1, 1], 0);
    let t = Sources::from([(k, false), (Key::at([0, 0], 1), false)]);
    assert_eq!(contacts(k, &t, &pages).1 & 0xa2, 0xa2);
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
        let chosen = patches(&sources, &dense_roots(), view(eye[0], eye[1]), 5000, false).unwrap();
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
            let leaves = patches(&s, &dense_roots(), v, 4096, false).unwrap();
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
    assert!(frag.contains("terrain_contact(in_terrain_lod >> 9u"));
    assert!(frag.contains("min(16.0, side / chunks)"));
    for (bit, first, last, normal, tangent) in [
        (1, 16, 64, "pos.x", "y"),
        (2, 32, 128, "end.x", "y"),
        (4, 16, 32, "pos.y", "x"),
        (8, 64, 128, "end.y", "x"),
    ] {
        assert!(frag.contains(&format!(
            "(mask & {bit}u) != 0u) edge = max(edge, terrain_edge_contact(mask, {first}u, {last}u, {normal}, vec2(pos.{tangent}, end.{tangent}), width))"
        )));
    }
    for (bit, distance) in [
        "length(pos)",
        "length(vec2(end.x, pos.y))",
        "length(vec2(pos.x, end.y))",
        "length(end)",
    ]
    .iter()
    .enumerate()
    {
        assert!(frag.contains(&format!(
            "(mask & {}u) != 0u) d = min(d, {distance})",
            16 << bit
        )));
    }
}

// CPU mirror of terrain_contact, terrain_bilinear and terrain_input. The
// caller supplies the local texture and can reject any non-local access.
fn material_input(
    block: Block,
    pos: [f32; 2],
    mut node: impl FnMut([usize; 2]) -> [f32; 10],
) -> ([f32; 10], f32) {
    let [x, z] = pos;
    let (side, width, stride) = if block.full {
        (256., 32., 4.)
    } else {
        (64., 16.0_f32.min(64. / (1 << block.key.level) as f32), 2.)
    };
    let mask = (block.packed_lod() as u32 | 0x80000000) >> 9;
    let distances = [
        x,
        side - x,
        z,
        side - z,
        x.hypot(z),
        (side - x).hypot(z),
        x.hypot(side - z),
        (side - x).hypot(side - z),
    ];
    let smooth = |distance: f32| {
        let t = (distance / width).clamp(0., 1.);
        t * t * (3. - 2. * t)
    };
    let active = |bit: usize| mask & (1u32 << bit) != 0;
    let mut b = 0.0_f32;
    for (bit, distance) in distances.into_iter().enumerate() {
        if !active(bit) {
            continue;
        }
        let mut influence = 1. - smooth(distance);
        if bit < 4 {
            let [first, last] = [[4, 6], [5, 7], [4, 5], [6, 7]][bit];
            let along = if bit < 2 { z } else { x };
            if !active(first) {
                influence *= smooth(along);
            }
            if !active(last) {
                influence *= smooth(side - along);
            }
        }
        b = b.max(influence);
    }
    let mix =
        |a: [f32; 10], b: [f32; 10], t: f32| std::array::from_fn(|i| a[i] * (1. - t) + b[i] * t);
    let mut sample = |step: f32| {
        let grid = pos.map(|v| v / step);
        let [l, u] = grid.map(|v| (v.floor() * step) as usize);
        let [r, v] = grid.map(|v| (v.ceil() * step) as usize);
        assert!(r <= side as usize && v <= side as usize);
        let top = mix(node([l, u]), node([r, u]), grid[0].fract());
        let bottom = mix(node([l, v]), node([r, v]), grid[0].fract());
        mix(top, bottom, grid[1].fract())
    };
    let input = if b == 0. {
        sample(1.)
    } else if b == 1. {
        sample(stride)
    } else {
        mix(sample(1.), sample(stride), b)
    };
    (input, b)
}

#[test]
fn material_transition_matches_permuted_palettes_and_baked_t_junctions() {
    // Full -> L0 and both halves of every finer edge meeting a coarse one.
    let pages = dense_roots();
    let palette = [5, 1, 6, 0, 7, 2, 4, 3];
    let reversed = [3, 4, 2, 7, 0, 6, 1, 5];
    let mean = |p: [u8; 8], s: [f32; 10]| {
        let color = p
            .iter()
            .enumerate()
            .map(|(i, &id)| s[i] * (id as f32 / 8.))
            .sum::<f32>();
        [color, 1. - color]
    };
    let normal = |v: [f32; 10]| [v[8], (1. - v[8] * v[8] - v[9] * v[9]).max(0.).sqrt(), v[9]];
    let bake = |v: [f32; 10]| {
        let [c, r] = mean(palette, v);
        let mut packed = v;
        packed[0] = srgb_to_linear(((1.055 * c.powf(1. / 2.4) - 0.055) * 255.).round() / 255.);
        packed[1] = (r * 255.).round() / 255.;
        packed
    };
    for level in 0u8..=4 {
        let coarse = Key::at([0, 0], level);
        let full = level == 0;
        let half = level.saturating_sub(1);
        let stride = if full { 4 } else { 2 };
        let side = if full { 256 } else { 64 };
        for row in 0..=i32::from(!full) {
            let fine = Key::at([-1, row << half], half);
            let sources = Sources::from([(fine, full), (coarse, false)]);
            let leaves = patches(&sources, &pages, view(0., 0.), 4096, false).unwrap();
            let block = |k| Block {
                key: k,
                full: sources[&k],
                flags: contacts(k, &sources, &pages).1,
                patch: leaves.values().find(|(key, _)| *key == k).unwrap().1,
                range: 0,
                offset: [0; 2],
            };
            let a = block(fine);
            let b = block(coarse);
            assert_eq!(a.flags, 0xa2);
            assert_eq!(b.flags, 0);
            let offset = row as usize * 32;
            let weights = |j: usize, p: [u8; 8]| {
                let bytes = if j.is_multiple_of(2) {
                    [0, 100, 60, 40, 25, 15, 10, 5]
                } else {
                    [0, 5, 10, 15, 25, 40, 60, 100]
                };
                let mut s = [0.; 10];
                for i in 0..8 {
                    s[i] = bytes[p[i] as usize] as f32 / 255.;
                }
                s[8] = if j.is_multiple_of(2) { -0.5 } else { 0.25 };
                s[9] = 0.125;
                s
            };
            for morph in [0., 0.5, 1.] {
                for f in [0.25, 0.5, 0.75] {
                    let z = 2. + f * (1. - morph);
                    let pos = [side as f32, z * stride as f32];
                    let mut reads = BTreeSet::new();
                    let (left, blend) = material_input(a, pos, |[x, j]| {
                        reads.insert([x, j]);
                        if !j.is_multiple_of(stride) {
                            let mut spike = [0.; 10];
                            spike[3] = 1.;
                            spike[8] = 1.;
                            return spike;
                        }
                        let v = weights(offset + j / stride, palette);
                        if level > 1 { bake(v) } else { v }
                    });
                    assert_eq!(blend, 1.);
                    assert!(reads.iter().all(|&[x, j]| x == side && j % stride == 0));
                    assert_eq!(left[3], 0.); // 0,1,0 counterexample
                    let (right, other) = material_input(b, [0., offset as f32 + z], |[x, j]| {
                        assert_eq!(x, 0);
                        if full {
                            weights(j, reversed)
                        } else {
                            bake(weights(j, palette))
                        }
                    });
                    assert_eq!(other, 0.);
                    assert_eq!(normal(left), normal(right));
                    if full {
                        assert_eq!(
                            select_top_terrain_layers(palette, left[..8].try_into().unwrap()),
                            select_top_terrain_layers(reversed, right[..8].try_into().unwrap())
                        );
                    } else {
                        let expected = if level == 1 {
                            mean(palette, left)
                        } else {
                            [left[0], left[1]]
                        };
                        assert!((expected[0] - right[0]).abs() < 0.005);
                        assert!((expected[1] - right[1]).abs() < 0.002);
                    }
                }
            }
        }
    }
    // Diagonal alone activates the corner, not the entire adjacent edge.
    let k = Key::at([-1, -1], 0);
    let sources = Sources::from([(k, true), (Key::at([0, 0], 0), false)]);
    let a = Block {
        key: k,
        full: true,
        flags: contacts(k, &sources, &pages).1,
        patch: patches(&sources, &pages, view(0., 0.), 4096, false)
            .unwrap()
            .values()
            .next()
            .unwrap()
            .1,
        range: 0,
        offset: [0; 2],
    };
    assert_eq!(a.flags, 128);
    for (pos, want) in [([256., 256.], 1.), ([256., 240.], 0.5), ([256., 220.], 0.)] {
        let (_, b) = material_input(a, pos, |_| [0.; 10]);
        assert_eq!(b, want);
    }
}

#[test]
fn sparse_contact_at_last_chunk_of_edge_balances_without_a_first_chunk() {
    let a = Key::at([12, 0], 2);
    let b = Key::at([16, 0], 4);
    for z in [1, 2, 3] {
        let pages = forest([[15, 3], [16, z]]);
        let mut s = Sources::from([(a, false), (b, false)]);
        balance(&mut s, &pages);
        assert_eq!(
            owner(&s, &pages, [15, 3]).unwrap().level,
            if z == 1 { 2 } else { 3 }
        );
        let spans = patches(&s, &pages, view(4096., 900.), 1000, false).unwrap();
        for (key, p) in spans.values() {
            assert!(p.level >= key.level + 2);
            if key == &b && p.x0 == 4096 && z != 3 {
                for i in 0..p.edge_segment_count() {
                    assert_eq!(edge_mode(*p, TerrainEdge::West, i), TerrainEdgeMode::Same);
                }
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
        let mut actual: Vec<_> = patches(&sources, &dense_roots(), v, 2048, false)
            .unwrap()
            .into_values()
            .map(|(_, p)| p)
            .collect();
        actual.sort();
        assert_eq!(actual, reference);
    }
}

#[test]
fn empty_neighbor_does_not_suppress_full_or_morph_its_edge() {
    let left = [15, 0];
    for (other, expected) in [([31, 15], true), ([16, 0], false), ([16, 1], false)] {
        let mut pages = forest([left, other]);
        pages.retain(|k, _| k.level == 4 || k.origin()[0] < 16);
        let c = cut(Query {
            foliage_distance: 0.,
            pages: &pages,
            view: view(4094., 128.),
            cap: 8192,
            history: &BTreeSet::new(),
            full: &BTreeSet::from([left]),
        });
        assert_eq!(c.full.contains(&left), expected, "neighbor {other:?}");
        let near: Vec<_> = c.blocks.iter().filter(|b| b.key.origin()[0] < 16).collect();
        assert!(!near.is_empty());
        if expected {
            assert!(near.iter().all(|b| b.full && b.flags == 0));
            assert!(
                near.iter()
                    .any(|b| b.patch.x1() == 4096 && b.patch.level == 0)
            );
            for b in near.iter().filter(|b| b.patch.x1() == 4096) {
                for segment in 0..b.patch.edge_segment_count() {
                    assert_eq!(
                        edge_mode(b.patch, TerrainEdge::East, segment),
                        TerrainEdgeMode::Same
                    );
                }
            }
        } else {
            assert!(near.iter().all(|b| b.key.level == 3 && b.flags != 0));
        }
    }
}

// Rotate the entire sparse window around the grid origin, reflecting it
// first to exercise each possible inactive end of each edge.
fn orient<T: Copy + std::ops::Sub<Output = T>>(
    [mut x, mut z]: [T; 2],
    end: T,
    transform: u8,
) -> [T; 2] {
    if transform >= 4 {
        z = end - z;
    }
    for _ in 0..transform % 4 {
        (x, z) = (end - z, x);
    }
    [x, z]
}

fn sparse_pair(level: u8, neighbor: [i32; 2], hole: Option<[i32; 2]>, transform: u8) -> [Block; 2] {
    let side = 1 << level;
    let chunk = |c| orient(c, -1, transform);
    let coords = (-side..0)
        .flat_map(|x| (0..2 * side).map(move |z| [x, z]))
        .filter(|&c| Some(c) != hole)
        .chain([neighbor])
        .map(chunk);
    let mut pages = forest(coords);
    let coarse = Key::at(chunk(neighbor), level + 1);
    // Stop the fine side one level before the available coarse neighbour.
    pages.retain(|k, _| {
        k.level > level || (k.level == level && Key::at(k.origin(), level + 1) != coarse)
    });
    let selected = select_world(&pages, view(0., 0.), 4096);
    assert!(selected.blocks.iter().any(|b| b.key == coarse));
    [0, side].map(|z| {
        let k = Key::at(chunk([-1, z]), level);
        *selected.blocks.iter().find(|b| b.key == k).unwrap()
    })
}

#[test]
fn partial_edge_material_agrees_across_rotated_equal_level_seams() {
    for transform in 0..8 {
        let local = |p| orient(p, 64., transform);
        // Odd texels produce 0,1,0 at 62..=64, nested samples see only zeros.
        let spike = |p: [usize; 2]| [(p[usize::from(transform % 2)] % 2) as f32; 10];
        for (neighbor, corner) in [([0, 0], false), ([0, 1], true), ([1, 0], false)] {
            let [a, b] = sparse_pair(1, neighbor, None, transform);
            if neighbor == [1, 0] {
                assert_eq!([a.flags, b.flags], [0, 0]);
            }
            if transform == 0 && neighbor == [0, 0] {
                assert_eq!([a.flags, b.flags], [34, 0]);
                let values = [(a, 64.), (b, 0.)].map(|(tile, z)| {
                    let (color, blend) = material_input(tile, [63., z], spike);
                    (blend, color[0])
                });
                println!("A/B at x=-8: {values:?}");
                assert_eq!(values, [(0., 1.); 2]);
            }
            for i in 0..=256 {
                let x = i as f32 / 4.;
                let left = material_input(a, local([x, 64.]), spike);
                let right = material_input(b, local([x, 0.]), spike);
                assert_eq!(
                    left, right,
                    "transform {transform}, neighbor {neighbor:?}, x={x}"
                );
                let t = ((64. - x) / 16.).min(1.);
                let radial = 1. - t * t * (3. - 2. * t);
                assert_eq!(left.1, if corner { radial } else { 0. });
            }
            if neighbor[0] == 0 {
                let start = neighbor[1] as f32 * 32.;
                for i in 0..=128 {
                    assert_eq!(
                        material_input(a, local([64., start + i as f32 / 4.]), spike).1,
                        1.
                    );
                }
                // A smooth fade on the free half, with no effect on the contact itself.
                let blend = |z| material_input(a, local([64., z]), spike).1;
                let fade = if corner {
                    [0., 8., 16.]
                } else {
                    [64., 56., 48.]
                };
                assert_eq!(fade.map(blend), [0., 0.5, 1.]);
            }
        }
    }
}

#[test]
fn sparse_material_does_not_cross_missing_l3_corner_chunk() {
    let [a, b] = sparse_pair(3, [0, 7], Some([-1, 8]), 0);
    assert_eq!([a.flags, b.flags], [130, 0]);
    // B has no geometry in its last eight grid intervals. The first
    // common vertex and all live fragments beyond it must agree.
    for i in 0..=224 {
        let x = i as f32 / 4.;
        let node = |[col, _]: [usize; 2]| [(col % 2) as f32; 10];
        assert_eq!(
            material_input(a, [x, 64.], node),
            material_input(b, [x, 0.], node),
            "x={x}"
        );
    }
    assert_eq!(material_input(a, [64., 60.], |_| [0.; 10]).1, 1.);
}

#[test]
fn diagonal_at_middle_of_sparse_edge_keeps_nested_material() {
    let mut pages = forest([[-1, 0], [0, 1]]);
    pages.retain(|k, _| k.level >= 2 || (k.level == 1 && k.origin()[0] < 0));
    let c = select_world(&pages, view(0., 0.), 4096);
    let a = *c
        .blocks
        .iter()
        .find(|b| b.key == Key::at([-1, 0], 1))
        .unwrap();
    assert_eq!(a.flags, 2);
    assert_eq!(material_input(a, [64., 32.], |_| [0.; 10]).1, 1.);
    assert_eq!(material_input(a, [64., 0.], |_| [0.; 10]).1, 0.);
}
#[test]
fn regional_grass_keeps_full_coverage_beyond_four_lod_distances() {
    let pages = forest([[0, 0]]);
    let requested = BTreeSet::from([[0, 0]]);
    let result = cut(Query {
        foliage_distance: 1000.,
        pages: &pages,
        view: view(960., 128.),
        cap: 10000,
        full: &requested,
        history: &Default::default(),
    });
    assert_eq!(result.full, requested);
}
