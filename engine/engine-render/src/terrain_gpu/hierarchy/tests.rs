use super::*;

fn key(x: i32, level: u8) -> Key {
    Key::at([x, 0], level)
}

#[test]
fn hierarchy_slots_hold_both_generations_through_retry_and_reclaim() {
    let root = key(0, 4);
    let next = key(16, 4);
    let mut active = TerrainSlotPool::new(3);
    active.set_group(&[root], 0, 5, || Ok(())).unwrap();
    let mut pending = active.clone();
    // A failed recorder quarantines its destination until upload completion.
    assert!(
        pending
            .set_remove_group(&[root], &[next], 7, 8, |_| Err(invalid("recording")))
            .is_err()
    );
    assert_eq!(pending.active_slot(root), Some(0));
    assert_eq!(pending.free_after_reclaim(100, 7), 1);
    assert_eq!(pending.free_after_reclaim(100, 8), 2);
    pending
        .set_remove_group(&[root], &[next], 7, 9, |_| Ok(()))
        .unwrap();
    // Simulate successful transfer, failed graphics and a later frame on old data.
    assert_eq!(active.active_slot(root), Some(0));
    assert_eq!(active.active_slot(next), None);
    pending.extend_retirement(0, 10);
    active = pending;
    assert_eq!(active.active_slot(root), None);
    assert_eq!(active.active_slot(next), Some(1));
    assert_eq!(active.free_after_reclaim(9, 9), 1);
    assert_eq!(active.free_after_reclaim(10, 4), 1);
    assert_eq!(active.free_after_reclaim(10, 9), 2);
}

#[test]
fn residency_prioritizes_roots_before_children_and_admits_teleports_in_reserve() {
    let budget = TerrainHierarchyBudget {
        slots: 6,
        reserve: 1,
        ..Default::default()
    };
    let mut pool = TerrainSlotPool::new(6);
    let full = TerrainSlotPool::new(2);
    let roots: BTreeSet<_> = (0..6).map(|i| key(i * 16, 4)).collect();
    let mut keys = roots.clone();
    keys.extend((0..4).map(|level| key(0, level)));
    let first = resident(&keys, &BTreeSet::new(), [0., 0.], budget, 2, &pool, &full);
    assert_eq!(first.dropped, 1);
    assert_eq!(first.refused, 4);
    assert_eq!(first.pages, roots.iter().take(5).copied().collect());
    pool.set_group(
        &first.pages.into_iter().collect::<Vec<_>>(),
        0,
        1,
        || Ok(()),
    )
    .unwrap();
    keys.extend((10..16).map(|i| key(i * 16, 4)));
    let moved = resident(&keys, &BTreeSet::new(), [245., 0.], budget, 2, &pool, &full);
    assert!(moved.pages.contains(&key(240, 4)));
    assert_eq!(moved.pages.len(), 5);
    assert_eq!(moved.pages.difference(&roots).count(), 1);
}

#[test]
fn instance_history_and_scatter_keys_survive_order_changes_and_distinguish_views() {
    let frame = |x| TerrainFrame {
        origin: WorldPoint::from_meters([x, 0., 0.]),
        id: TerrainId(4),
        layer: 1,
        compressed_preview: false,
        casts_shadow: true,
    };
    let a = frame(1.);
    let b = frame(2000.);
    let screen = TemporalViewId::Screen;
    let viewport = TemporalViewId::Viewport(ViewportId(4));
    let before = instance_keys(screen, &[a, b], |_| true);
    let after = instance_keys(screen, &[b, a], |_| true);
    assert_eq!(before, [after[1], after[0]]);
    let other = instance_keys(viewport, &[b, a], |_| true);
    let buffers: BTreeMap<_, _> = before
        .iter()
        .chain(&other)
        .enumerate()
        .map(|(n, &k)| ((0, k), n))
        .collect();
    assert_eq!(buffers.len(), 4);
    assert_eq!(buffers[&(0, after[0])], 1);
    let actions =
        scatter_resource_actions(&buffers, 0, after.iter().chain(&other).map(|&k| (k, true)));
    assert!(
        actions
            .iter()
            .all(|(_, a)| *a == terrain_foliage::gpu::ResourceAction::Reuse)
    );
    let repeated = instance_keys(screen, &[a, a], |_| true);
    assert_ne!(repeated[0], repeated[1]);
    let single = |t, enabled| instance_keys(screen, &[t], |_| enabled)[0];
    assert_eq!(single(a, false), single(b, false));
    assert_ne!(single(a, true), single(b, true));
}

#[test]
fn full_page_input_budget_counts_reserved_storage_before_publication() {
    let mut format = TerrainChunkFormat::for_hierarchy(&TerrainDesc::default());
    format.layer_tiling.push(1.);
    let format = Arc::new(format);
    let mut palette = [u8::MAX; TERRAIN_PALETTE_SLOTS];
    palette[0] = 0;
    let data = TerrainChunkData {
        heights_q: &vec![0; 259 * 259],
        palette,
        weights: [&[255, 0, 0, 0].repeat(257 * 257), &vec![0; 257 * 257 * 4]],
        foliage: &vec![[255, 0]; 256 * 256],
    };
    let mut full = PreparedTerrainChunk::new(&format, [0, 0], &data).unwrap();
    full.staging.reserve_exact(37);
    full.chunk.heights_q.reserve_exact(17);
    full.chunk.leaf_sources.reserve_exact(11);
    let heap = full.staging.len()
        + full.staging.spare_capacity_mut().len()
        + size_of_val(data.heights_q)
        + size_of_val(full.chunk.heights_q.spare_capacity_mut())
        + size_of_val(full.chunk.leaf_sources.spare_capacity_mut())
        + full.chunk.height_ranges.memory_bytes();
    assert_eq!(full.memory_bytes(), heap);

    let mut rows = [0; 16];
    rows[0] = 1;
    let leaf = TerrainFarChunkData {
        coord: [0, 0],
        base: 0,
        heights: &[0; N],
        normals: &[[0; 2]; N],
        palette,
        weights: &[[255, 0, 0, 0, 0, 0, 0, 0]; N],
    };
    let mut page = PreparedTerrainPage::new(
        &format,
        TerrainPageData {
            revision: &Arc::new(()),
            key: key(0, 0),
            rows,
            range: [0; 2],
            heights: &[0; N],
            normals: leaf.normals,
            rgba: &[[0; 4]; N],
            leaf: Some(leaf),
        },
        Some(full),
    )
    .unwrap();

    let original = Signature::of(&page);
    page.full.as_mut().unwrap().chunk.heights_q[0] = 42;
    assert_ne!(Signature::of(&page).full, original.full, "diagonal halo");
    page.full.as_mut().unwrap().chunk.heights_q[0] = 0;
    let foliage = page.full.as_ref().unwrap().staging.len() - 1;
    page.full.as_mut().unwrap().staging[foliage] ^= 1;
    assert_ne!(Signature::of(&page).full, original.full, "packed foliage");
    page.full.as_mut().unwrap().staging[foliage] ^= 1;
    for offset in [NORMAL, COLOR, SECOND] {
        page.bytes[offset] ^= 1;
        assert_ne!(Signature::of(&page).page, original.page);
        page.bytes[offset] ^= 1;
    }
    page.page.rows[0] ^= 1;
    assert_ne!(Signature::of(&page).page, original.page);
    page.page.rows[0] ^= 1;
    assert_eq!(Signature::of(&page), original);
    let mut budget = TerrainHierarchyBudget {
        slots: 9,
        reserve: 1,
        patch_bytes: 1 << 16,
        scratch_bytes: 9 * 4096 + size_of_val(&page) + page.bytes.capacity() + N * 4 + heap,
        ..Default::default()
    };
    budget.check(5, 1 << 20, 0).unwrap();
    let mut updates = vec![page];
    assert!(budget.accepts_updates(&updates));
    budget.scratch_bytes -= 1;
    assert!(!budget.accepts_updates(&updates));
    budget.scratch_bytes += 1;
    updates.reserve_exact(3);
    assert!(!budget.accepts_updates(&updates));
    budget.scratch_bytes += size_of_val(updates.spare_capacity_mut());
    assert!(budget.accepts_updates(&updates));
    budget.scratch_bytes -= 1;
    assert!(!budget.accepts_updates(&updates));
}

#[test]
fn gpu_limits_preflight_rounded_tables_two_views_max_shadows_and_checkerboard() {
    let mut b = TerrainHierarchyBudget {
        slots: 32,
        reserve: 4,
        patch_bytes: 1_000_000,
        ..Default::default()
    };
    let bytes = b.check(8, 800_000, 0).unwrap();
    assert_eq!(b.patch_bytes, 524288);
    let passes = 2 * terrain_foliage::cull::MAX_PASSES;
    let cap = b.block_cap(8, 2, passes);
    assert!((128..256).contains(&cap));
    assert!((cap * 32 * passes).next_power_of_two() <= 800_000);
    let rows = std::array::from_fn(|i| if i % 2 == 0 { 0xaaaa } else { 0x5555 });
    let mut pages = Pages::new();
    for x in [0, 16] {
        pages.insert(
            key(x, 4),
            Arc::new(Page {
                rows,
                heights: vec![0; N].into(),
                range: [0; 2],
                table: Default::default(),
            }),
        );
    }
    for x in [0., 8100.] {
        let c = cut(Query {
            foliage_distance: 0.,
            pages: &pages,
            view: terrain::TerrainView {
                origin: [0.; 3].into(),
                camera: [x, 0., 0.],
                cell_size: 1.,
                height_step: 1.,
                height_above_terrain: 0.,
                lod_base_distance: 64.,
            },
            cap,
            full: &BTreeSet::new(),
            history: &BTreeSet::new(),
        });
        assert_eq!((c.blocks.len(), c.stats.dropped_roots), (128, 1));
    }
    for mut bad in [
        TerrainHierarchyBudget {
            full_reserve: 0,
            ..b
        },
        TerrainHierarchyBudget {
            gpu_bytes: bytes - 1,
            ..b
        },
        TerrainHierarchyBudget {
            scratch_bytes: 1,
            ..b
        },
        TerrainHierarchyBudget {
            staging_bytes: (64 << 20) - 1,
            ..b
        },
    ] {
        assert!(bad.check(8, 800_000, 0).is_err());
    }
    assert_eq!(upload_batch_capacity(STRIDE, 4), Some(64 << 20));
    assert!(b.check(8, 128, 0).is_err());
}

#[test]
fn storage_formats_and_live_index_ranges_preserve_signed_quanta() {
    let (_, indices, _) = terrain_patch_mesh();
    for (i, r) in block_ranges().iter().enumerate() {
        let n = 16 >> i;
        let first = r.first_index as usize;
        let tris = &indices[first..first + r.index_count as usize];
        assert_eq!(tris.len(), n * n * 6);
        assert!(
            tris.iter()
                .all(|&v| usize::from(v % 17) <= n && usize::from(v / 17) <= n)
        );
    }
    let revision = Arc::new(());
    let format = Arc::new(TerrainChunkFormat::new(&TerrainDesc::default()));
    let mut grid = vec![i32::MIN; N];
    grid[N - 1] = i32::MAX;
    let data = TerrainPageData {
        revision: &revision,
        key: key(0, 4),
        rows: [u16::MAX; 16],
        range: [i32::MIN, i32::MAX],
        heights: &grid,
        normals: &[[0; 2]; N],
        rgba: &[[0; 4]; N],
        leaf: None,
    };
    let page = PreparedTerrainPage::new(&format, data, None).unwrap();
    for i in [0, N - 1] {
        let u = u32::from_ne_bytes(page.bytes[i * 4..i * 4 + 4].try_into().unwrap());
        assert_eq!(u as i32, grid[i]);
    }
    let mut rows = [0; 16];
    rows[0] = 2;
    assert!(key(-32768, 4).validate(rows).is_ok());
    rows[0] = 1;
    assert!(key(-32768, 4).validate(rows).is_err());
    assert!(
        Key {
            level: 4,
            coord: [i32::MIN, 0]
        }
        .validate(rows)
        .is_err()
    );
}

#[test]
fn terrain_hierarchy_synthetic_fixed_window() {
    // Grid spacing 1 vs 16 chunks, identical square query of +/-32 chunks.
    // Lookup cost excludes construction of the persistent coverage index.
    for sparse in [false, true] {
        for side in [32, 64, 128] {
            let step = if sparse { 16 } else { 1 };
            let world: BTreeSet<_> = (-side / 2..side / 2)
                .flat_map(|x| (-side / 2..side / 2).map(move |z| [x * step, z * step]))
                .collect();
            let mut masks = BTreeMap::new();
            let mut visited = 0;
            for x in -32..32 {
                for &coord in world.range([x, -32]..[x, 32]) {
                    visited += 1;
                    for l in 0..=4 {
                        let k = Key::at(coord, l);
                        let [a, b] = k.origin();
                        masks.entry(k).or_insert([0u16; 16])[(coord[1] - b) as usize] |=
                            1 << (coord[0] - a);
                    }
                }
            }
            let budget = TerrainHierarchyBudget::default();
            let target = resident(
                &masks.keys().copied().collect(),
                &BTreeSet::new(),
                [0., 0.],
                budget,
                16,
                &TerrainSlotPool::new(budget.slots),
                &TerrainSlotPool::new(16),
            );
            let pages: Pages = target
                .pages
                .into_iter()
                .map(|key| {
                    (
                        key,
                        Arc::new(Page {
                            rows: masks[&key],
                            range: [0; 2],
                            heights: vec![0; N].into(),
                            table: Default::default(),
                        }),
                    )
                })
                .collect();
            let v = terrain::TerrainView {
                origin: [0.; 3].into(),
                camera: [0., 0., 0.],
                cell_size: 1.,
                height_step: 1.,
                height_above_terrain: 0.,
                lod_base_distance: 64.,
            };
            let c = cut(Query {
                foliage_distance: 0.,
                pages: &pages,
                view: v,
                cap: budget.block_cap(16, 1, 1),
                history: &BTreeSet::new(),
                full: &BTreeSet::new(),
            });
            assert!(c.stats.visited <= pages.len() && pages.len() <= 480);
            assert!(
                c.blocks.iter().any(|b| b.key.level == 0),
                "camera remained at a root"
            );
            let region_count = if sparse {
                world.len()
            } else {
                world.len() / 256
            };
            let ram = world.len() * 8
                + region_count * 40
                + pages.len() * (size_of::<Page>() + 4 * N)
                + c.blocks.len() * size_of::<Block>();
            let gpu = budget.slots as usize * N * 18
                + 16 * (257 * 257 * 12 + 256 * 256 * 2)
                + FRAMES_IN_FLIGHT
                    * ((16 + budget.slots as usize) * TERRAIN_CHUNK_TABLE_ENTRY_SIZE
                        + (32 * c.blocks.len()).next_power_of_two());
            println!(
                "synthetic sparse={sparse} chunks={} queried={visited} resident={} visits={} records={} RAM={ram} GPU={gpu}",
                world.len(),
                pages.len(),
                c.stats.visited,
                c.blocks.len()
            );
        }
    }
}

#[test]
fn nested_validation_distinguishes_holes_from_shared_live_vertices() {
    let mut parent = Page {
        rows: [0; 16],
        range: [-200000, 200000],
        heights: vec![0; N].into(),
        table: Default::default(),
    };
    let mut child = Page {
        rows: [0; 16],
        range: [-10, 10],
        heights: vec![0; N].into(),
        table: Default::default(),
    };
    parent.rows[8] = 1 << 8;
    child.rows[0] = 1;
    let key = Key::at([-8, -8], 3);
    let idx = 32 * 65 + 32;
    parent.heights[idx] = 1;
    assert!(validate_child(&parent, key, &child).is_err());
    child.heights[0] = 1;
    parent.heights[N - 1] = 5;
    validate_child(&parent, key, &child).unwrap();
    child.rows[0] = 3;
    assert!(validate_child(&parent, key, &child).is_err());
    child.rows[0] = 1;
    child.range[1] = 200001;
    assert!(validate_child(&parent, key, &child).is_err());
}

#[test]
fn decal_runs_follow_exact_page_set_range_and_instance() {
    use ash::vk::Handle;
    let mut draws = Vec::new();
    let sequence = [
        (1, 0, None),
        (1, 0, None),
        (2, 0, None),
        (2, 0, Some(3)),
        (2, 0, Some(3)),
        (2, 1, Some(3)),
        (2, 1, Some(3)),
    ];
    for (i, (set, range, list)) in sequence.into_iter().enumerate() {
        let block = block_ranges()[range];
        let start = if i == 6 { draws.len() } else { 0 };
        append_draw(
            &mut draws,
            start,
            TerrainDrawBatch {
                decal_list: list,
                descriptor_set: vk::DescriptorSet::from_raw(set),
                first_index: block.first_index,
                index_count: block.index_count,
                first_instance: 12 + i as u32,
                instance_count: 1,
                push_constants: TerrainPushConstants {
                    origin_cell_size: [0.; 4],
                    height_lod_camera_shadow: [0.; 4],
                    anchor: [0; 4],
                },
            },
        );
    }
    assert_eq!(
        draws
            .iter()
            .map(|d| (d.first_instance, d.instance_count))
            .collect::<Vec<_>>(),
        [(12, 2), (14, 1), (15, 2), (17, 1), (18, 1)]
    );
    for d in draws {
        for i in d.first_instance..d.first_instance + d.instance_count {
            let (set, range, list) = sequence[(i - 12) as usize];
            assert_eq!(
                (d.descriptor_set.as_raw(), d.first_index, d.decal_list),
                (set, block_ranges()[range].first_index, list)
            );
        }
    }
}

#[test]
fn moving_window_reclaims_entire_branches_and_recovers_full_after_return() {
    let budget = TerrainHierarchyBudget {
        slots: 6,
        reserve: 1,
        full_reserve: 1,
        ..Default::default()
    };
    let mut slots = TerrainSlotPool::new(6);
    let mut full = TerrainSlotPool::new(2);
    let mut serial = 0u64;
    let mut count = 0;
    let mut used = BTreeSet::new();
    for region in [0, 1, 2, 3, 4, 5, 6, 5, 4, 3, 2, 1, 0] {
        let x = region * 64;
        let root = key(x, 4);
        let path: BTreeSet<_> = (0..=4).map(|l| key(x, l)).collect();
        let eye = [x as f64 + 0.5, 0.5];
        // One root upload fits even before retiring the previous branch.
        // Next submit only the four new children including full, never that root again.
        for root_only in [true, false] {
            serial += 1;
            let incoming = path
                .iter()
                .filter(|k| (k.level == 4) == root_only)
                .map(|&k| (k, k.level == 0));
            let window = Window::new(&[root], budget, &slots, &full, incoming).unwrap();
            assert!(window.pages.is_subset(&path));
            let target = resident(&window.pages, &window.full, eye, budget, 2, &slots, &full);
            let mut staged = slots.clone();
            let mut staged_full = full.clone();
            let added = stage_slots(&mut staged, &target.pages, serial, serial).unwrap();
            let new_full = stage_slots(&mut staged_full, &target.full, serial, serial).unwrap();
            if root_only {
                assert_eq!(added, [root]);
                assert!(new_full.is_empty());
                assert_eq!(slots.active_slot(root), None);
                if count > 0 {
                    assert_eq!(slots.active_keys().count(), 5);
                    assert_eq!(full.active_keys().count(), 1);
                    assert_eq!(staged.retired_count(), 5);
                    assert_eq!(staged_full.retired_count(), 1);
                    assert_eq!(staged.clone().free_after_reclaim(serial - 1, serial), 0);
                    // The prior L4 was uploaded one batch before its four descendants.
                    assert_eq!(staged.clone().free_after_reclaim(serial, serial - 3), 0);
                    assert_eq!(staged.clone().free_after_reclaim(serial, serial - 2), 1);
                    assert_eq!(
                        staged_full.clone().free_after_reclaim(serial, serial - 2),
                        1
                    );
                    assert_eq!(
                        staged_full.clone().free_after_reclaim(serial - 1, serial),
                        1
                    );
                }
            } else {
                assert_eq!(added.len(), 4);
                assert_eq!(new_full, [[x, 0]]);
                assert_eq!(target.pages, path);
                assert_eq!(staged.active_slot(root), slots.active_slot(root));
            }
            slots = staged;
            full = staged_full;
            slots.reclaim(serial, serial);
            full.reclaim(serial, serial);
            let pages: Pages = slots
                .active_keys()
                .map(|k| {
                    used.insert(slots.active_slot(k).unwrap());
                    let mut rows = [0; 16];
                    rows[0] = 1;
                    (
                        k,
                        Arc::new(Page {
                            rows,
                            range: [0; 2],
                            heights: vec![0; N].into(),
                            table: Default::default(),
                        }),
                    )
                })
                .collect();
            let c = cut(Query {
                foliage_distance: 0.,
                pages: &pages,
                full: &full.active_keys().collect(),
                history: &BTreeSet::new(),
                cap: 2048,
                view: terrain::TerrainView {
                    origin: [0.; 3].into(),
                    camera: [eye[0] as f32 * 256., 0., 128.],
                    cell_size: 1.,
                    height_step: 1.,
                    height_above_terrain: 0.,
                    lod_base_distance: 64.,
                },
            });
            assert!(!c.blocks.is_empty());
            if root_only {
                assert!(c.full.is_empty() && c.blocks.iter().all(|b| b.key == root));
            } else {
                assert_eq!(c.full, BTreeSet::from([[x, 0]]));
                assert!(c.blocks.iter().all(|b| b.full && b.key == key(x, 0)));
                count += 1;
            }
        }
    }
    assert_eq!((count, serial, used.len()), (13, 26, 6));
    println!(
        "moving window visits={count} publications={serial} physical slots={} full selections={count}",
        used.len()
    );
}

#[test]
fn root_window_preserves_other_views_and_rejects_stale_or_unbounded_input() {
    let budget = TerrainHierarchyBudget {
        slots: 7,
        reserve: 1,
        ..Default::default()
    };
    let mut pool = TerrainSlotPool::new(7);
    let mut full = TerrainSlotPool::new(2);
    let a = key(-16, 4);
    let b = key(64, 4);
    let path: Vec<_> = (0..=4).map(|l| key(-16, l)).collect();
    pool.set_group(&path, 0, 1, || Ok(())).unwrap();
    full.set_group(&[[-16, 0]], 0, 1, || Ok(())).unwrap();
    for ready in [false, true] {
        let w = Window::new(
            &[a, b],
            budget,
            &pool,
            &full,
            ready.then_some((b, false)).into_iter(),
        )
        .unwrap();
        let target = resident(&w.pages, &w.full, [64., 0.], budget, 2, &pool, &full);
        assert!(path.iter().all(|k| target.pages.contains(k)));
        assert!(target.full.contains(&[-16, 0]));
        assert_eq!(target.pages.contains(&b), ready);
    }
    for roots in [
        vec![a, a],
        vec![key(0, 2)],
        vec![key(32768, 4)],
        (0..15).map(|i| key(i * 16, 4)).collect(),
    ] {
        assert!(Window::new(&roots, budget, &pool, &full, std::iter::empty()).is_err());
    }
    assert!(Window::new(&[b], budget, &pool, &full, [(a, false)].into_iter()).is_err());
    let empty = Window::new(&[], budget, &pool, &full, std::iter::empty()).unwrap();
    assert!(empty.pages.is_empty() && empty.full.is_empty());
}

#[test]
fn ordered_window_funds_near_full_chain_before_other_views_and_retires_subsets() {
    let budget = TerrainHierarchyBudget {
        slots: 6,
        reserve: 1,
        ..Default::default()
    };
    let mut pool = TerrainSlotPool::new(6);
    let mut full = TerrainSlotPool::new(2);
    let mut wanted: Vec<_> = (0..=4)
        .rev()
        .map(|level| (key(-1, level), level == 0))
        .collect();
    wanted.push((key(32, 4), false));
    let make = |w: &[TerrainDemand], p: &TerrainSlotPool<Key>, f: &TerrainSlotPool| {
        Window::ordered(w, budget, p, f, w.iter().copied())
            .unwrap()
            .target(w, p, f, budget, 2)
    };
    let t = make(&wanted, &pool, &full);
    assert_eq!(t.full, BTreeSet::from([[-1, 0]]));
    assert_eq!(t.dropped, 1);
    assert_eq!(t.pages.len(), 5);
    assert!(Window::ordered(&wanted[1..], budget, &pool, &full, std::iter::empty()).is_err());
    stage_slots(&mut pool, &t.pages, 0, 1).unwrap();
    stage_slots(&mut full, &t.full, 0, 1).unwrap();
    let moved = [wanted[0], wanted[5]];
    let t = make(&moved, &pool, &full);
    assert_eq!(t.pages, BTreeSet::from([moved[0].0, moved[1].0]));
    assert!(t.full.is_empty());
    stage_slots(&mut pool, &t.pages, 3, 2).unwrap();
    assert_eq!(pool.free_count(), 0);
    let partial = make(&wanted, &pool, &full);
    assert_eq!(partial.pages, t.pages);
    assert!(partial.full.is_empty());
    pool.reclaim(3, 2);
    assert_eq!(make(&wanted, &pool, &full).full.len(), 1);
}

#[test]
fn terrain_initial_publication_reclaims_staging_before_retry_and_requires_confirmation() {
    let mut occupied = 2;
    let actual = initial_publication(
        &mut occupied,
        Vec::with_capacity(2),
        |n, pages| {
            assert_eq!(pages.capacity(), 2);
            Ok(if *n > 0 {
                TerrainPublication::Busy(pages)
            } else {
                TerrainPublication::Pending
            })
        },
        |n| {
            *n -= 1;
            Ok(())
        },
        |_| Ok(TerrainPublication::Installed(vec![(key(0, 4), false)])),
    )
    .unwrap();
    assert_eq!(occupied, 0);
    assert_eq!(actual, [(key(0, 4), false)]);
    assert!(
        initial_publication(
            &mut (),
            vec![],
            |_, _| Ok(TerrainPublication::Pending),
            |_| panic!(),
            |_| Ok(TerrainPublication::Pending)
        )
        .is_err()
    );
    assert!(
        initial_publication(
            &mut (),
            vec![],
            |_, p| Ok(TerrainPublication::Busy(p)),
            |_| Err(invalid("no fence")),
            |_| panic!()
        )
        .is_err()
    );
}

#[test]
fn terrain_common_flush_completes_pending_once_between_transfer_and_retry() {
    struct Queue {
        pending: Option<Publication>,
        sealed: bool,
        signaled: bool,
        transfer: usize,
        graphics: usize,
        installed: usize,
    }
    impl UploadQueue for Queue {
        fn submit_upload(&mut self) -> Result<Option<(TerrainId, u64)>, RenderError> {
            if !self.sealed {
                return Ok(None);
            }
            submit_transfer_once(&mut self.signaled, || {
                self.transfer += 1;
                Ok(())
            })?;
            self.graphics += 1;
            if self.graphics == 1 {
                return Err(RenderError::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
            }
            self.sealed = false;
            Ok(Some((TerrainId(3), 17)))
        }
        fn finish_page_upload(&mut self, id: TerrainId, serial: u64) {
            if id == TerrainId(3) && Publication::confirm(&mut self.pending, serial).is_some() {
                self.installed += 1;
            }
        }
    }
    let mut queue = Queue {
        pending: Some(Publication {
            replacement: None,
            signatures: Signatures::new(),
            serial: 17,
            prior_retired: [0; 2],
            previous_upload: 0,
            pages: Default::default(),
            slots: TerrainSlotPool::new(3),
            full_slots: TerrainSlotPool::new(2),
            new_full: Vec::new(),
            refused: 0,
            dropped_roots: 0,
        }),
        sealed: true,
        signaled: false,
        transfer: 0,
        graphics: 0,
        installed: 0,
    };
    assert!(queue.flush_uploads().is_err());
    queue.finish_page_upload(TerrainId(3), 16);
    queue.finish_page_upload(TerrainId(2), 17);
    assert!(queue.pending.is_some());
    queue.flush_uploads().unwrap();
    assert!(queue.pending.is_none());
    assert_eq!(queue.installed, 1);
    queue.flush_uploads().unwrap();
    queue.finish_page_upload(TerrainId(3), 17);
    assert_eq!((queue.transfer, queue.graphics, queue.installed), (1, 2, 1));
}

#[test]
fn scene_preflight_charges_paths_instances_replacement_slots_and_foliage() {
    let fits = |paths, instances, chunks, foliage| {
        TerrainHierarchyBudget::for_scene(paths, instances)
            .preflight(chunks, 60., [1, 1], 1, foliage)
            .is_ok()
    };
    assert!(fits(1, 16, 1024, None));
    assert!(!fits(1, 17, 1, None));
    assert!(fits(21, 1, 1, None));
    assert!(!fits(22, 1, 1, None));
    assert!(fits(22, 17, 0, None));
    // Room for one chain but not two after reserving replacement slots.
    assert!(fits(16, 1, 1024, None));
    assert!(!fits(16, 2, 1024, None));
    assert!(!fits(16, 9, 9, None));
    assert!(fits(1, 11, 1, None));
    assert!(!fits(1, 11, 1, Some((0, false))));
    assert!(fits(1, 1, 1024, Some((2, true))));
    let budget = TerrainHierarchyBudget::for_scene(8, 1);
    assert!(
        budget
            .preflight(1, f32::MAX / 32., [1; 2], 1, None)
            .is_err()
    );
    assert!(budget.preflight(1, 60., [4096; 2], 1, None).is_err());
    let tiny = TerrainHierarchyBudget {
        scratch_bytes: 1,
        ..budget
    };
    assert!(tiny.preflight(1, 60., [1; 2], 1, None).is_err());
}

#[test]
fn upload_preflight_distinguishes_legacy_bases_and_bordered_spans() {
    let valid =
        |coord, step, range, base| validate_terrain_chunk_bounds(coord, step, range, base).is_ok();
    assert!(valid([-32767, 32767], 1., [-1, 65534], Some(0)));
    assert!(!valid([32768, 0], 1., [0, 0], None));
    assert!(!valid([0, i32::MIN], 1., [0, 0], Some(0)));
    assert!(!valid([0; 2], 1., [-1, 65535], Some(0)));
    assert!(valid([0; 2], 1., [i32::MAX; 2], None));
    assert!(!valid([0; 2], 1., [i32::MAX; 2], Some(i32::MAX)));
    assert!(!valid([0; 2], f32::MAX, [0, 2], None));
    assert!(!valid([0; 2], f32::MAX, [0, 0], Some(0)));
}

#[test]
fn terrain_snapshot_reuses_only_matching_slots_and_waits_for_a_retired_generation() {
    let a = key(0, 0);
    let b = key(1, 0);
    let digest = |v| Signature {
        page: blake3::hash(&[v]),
        full: Some(blake3::hash(&[v, 1])),
    };
    let old = Signatures::from([(a, digest(1)), (b, digest(2))]);
    let next = Signatures::from([(a, digest(3)), (b, digest(2))]);
    let budget = TerrainHierarchyBudget {
        slots: 5,
        reserve: 1,
        ..Default::default()
    };
    let mut slots = TerrainSlotPool::new(5);
    let mut full = TerrainSlotPool::new(5);
    slots.set_group(&[a, b], 0, 1, || Ok(())).unwrap();
    full.set_group(&[a.coord, b.coord], 0, 1, || Ok(()))
        .unwrap();
    let old_slot = slots.active_slot(a);
    let stable = full.active_slot(b.coord);
    assert!(stage_replacements(&mut slots, &mut full, &old, &next, 2, budget, 5).unwrap());
    assert_eq!(
        stage_slots(&mut slots, &BTreeSet::from([a, b]), 2, 3).unwrap(),
        [a]
    );
    assert_eq!(
        stage_slots(&mut full, &BTreeSet::from([a.coord, b.coord]), 2, 3).unwrap(),
        [a.coord]
    );
    assert_ne!(old_slot, slots.active_slot(a));
    assert_eq!(stable, full.active_slot(b.coord));
    assert_eq!(slots.retired_count(), 1);
    let mut delayed = slots.clone();
    delayed.set_group(&[a, b], 5, 5, || Ok(())).unwrap();
    let mut blocked = delayed.clone();
    assert!(
        !stage_replacements(&mut blocked, &mut full.clone(), &next, &old, 6, budget, 5).unwrap()
    );
    delayed.reclaim(5, 5);
    assert!(
        stage_replacements(&mut delayed, &mut full.clone(), &next, &old, 6, budget, 5).unwrap()
    );
    let extra = key(2, 0);
    let mut too_many = next.clone();
    too_many.insert(extra, digest(0));
    assert!(stage_replacements(&mut slots, &mut full, &old, &too_many, 7, budget, 5).is_err());
}

#[test]
fn terrain_common_flush_after_undo_keeps_previous_window_and_quarantines_only_fresh_writes() {
    struct Queue {
        invalidate_after_submit: Option<TerrainUploadGuard>,
        signaled: bool,
        transfers: usize,
        pending: Option<Publication>,
        slots: TerrainSlotPool<Key>,
        full: TerrainSlotPool,
        attempts: u32,
        installed: bool,
    }
    impl UploadQueue for Queue {
        fn submit_upload(&mut self) -> Result<Option<(TerrainId, u64)>, RenderError> {
            submit_transfer_once(&mut self.signaled, || {
                self.transfers += 1;
                Ok(())
            })?;
            self.attempts += 1;
            if self.attempts == 1 {
                return Err(RenderError::Vulkan(vk::Result::ERROR_OUT_OF_DEVICE_MEMORY));
            }
            if let Some(guard) = self.invalidate_after_submit.take() {
                // Graphics submit succeeded. Undo wins just before the common
                // upload hook takes ownership of the matching serial.
                assert!(guard.current());
                guard.invalidate();
            }
            Ok(Some((TerrainId(0), 8)))
        }
        fn finish_page_upload(&mut self, _: TerrainId, serial: u64) {
            let mut publication = Publication::confirm(&mut self.pending, serial).unwrap();
            self.installed = publication.install_slots(&mut self.slots, &mut self.full);
        }
    }
    for late_undo in [false, true] {
        let a = key(0, 0);
        let mut slots = TerrainSlotPool::new(3);
        let mut full = TerrainSlotPool::new(3);
        slots.set_group(&[a], 0, 1, || Ok(())).unwrap();
        full.set_group(&[a.coord], 0, 1, || Ok(())).unwrap();
        let mut staged = slots.clone();
        let mut staged_full = full.clone();
        staged.set_group(&[a], 6, 8, || Ok(())).unwrap();
        staged_full.set_group(&[a.coord], 6, 8, || Ok(())).unwrap();
        let guard = TerrainUploadGuard::default();
        let publication = Publication {
            replacement: Some(Replacement {
                guard: guard.clone(),
                revision: Arc::new(()),
            }),
            serial: 8,
            previous_upload: 1,
            prior_retired: [0; 2],
            pages: Pages::new(),
            signatures: Signatures::new(),
            slots: staged,
            full_slots: staged_full,
            new_full: vec![],
            refused: 0,
            dropped_roots: 0,
        };
        let mut queue = Queue {
            pending: Some(publication),
            slots,
            full,
            invalidate_after_submit: late_undo.then(|| guard.clone()),
            signaled: false,
            transfers: 0,
            attempts: 0,
            installed: false,
        };
        assert!(queue.flush_uploads().is_err());
        if !late_undo {
            guard.invalidate();
        }
        queue.flush_uploads().unwrap();
        assert_eq!((queue.transfers, queue.attempts), (1, 2));
        assert!(queue.pending.is_none() && !guard.current());
        assert!(!queue.installed);
        assert_eq!(queue.slots.active_slot(a), Some(0));
        assert_eq!(queue.full.active_slot(a.coord), Some(0));
        for upload in [7, 8] {
            let expected = if upload == 7 { 1 } else { 2 };
            assert_eq!(queue.slots.free_after_reclaim(100, upload), expected);
            assert_eq!(queue.full.free_after_reclaim(100, upload), expected);
        }
    }
}

#[test]
fn terrain_capture_charges_all_placements_in_addition_to_scene_and_game() {
    let budget = TerrainHierarchyBudget::for_scene(1, 16);
    budget.check_views(6, 2).unwrap();
    assert!(budget.check_views(6, 3).is_err());
    budget.check_views(6, 2).unwrap();
    budget.check_views(5, 3).unwrap();
    assert!(budget.check_views(usize::MAX, 2).is_err());
    assert!(
        TerrainHierarchyBudget::for_scene(1, 18)
            .check_views(6, 3)
            .is_err()
    );
}

#[test]
fn terrain_capture_charges_only_additional_pairs_and_preserves_the_two_view_budget_on_failure() {
    let mut budget = TerrainHierarchyBudget::for_scene(1, 8);
    let scatter = scatter_bytes(terrain_foliage::cull::TYPE_COUNT, false, usize::MAX).unwrap();
    let bytes = budget.check_memory(98, usize::MAX, scatter, 4096).unwrap();
    let extra = 4 * FRAMES_IN_FLIGHT * scatter;
    budget.gpu_bytes = bytes + extra - 1;
    assert!(budget.extra_view_bytes(12, 98, scatter, bytes).is_err());
    assert_eq!(budget.extra_view_bytes(8, 98, scatter, bytes).unwrap(), 0);
    assert!(budget.check_views(4, 2).is_ok());
    assert!(budget.check_views(4, 3).is_err());
    budget.gpu_bytes += 1;
    assert_eq!(
        budget.extra_view_bytes(12, 98, scatter, bytes).unwrap(),
        extra
    );
    assert!(budget.extra_view_bytes(18, 98, 0, bytes).is_err());
    budget.scratch_bytes = budget.fixed_scratch(98);
    assert!(budget.extra_view_bytes(12, 98, 0, bytes).is_err());
    assert!(budget.extra_view_bytes(9, 98, usize::MAX, bytes).is_err());
}

#[test]
fn terrain_snapshot_four_full_corner_replacements_wait_only_for_retired_slots() {
    let coords = [[-1, -1], [-1, 0], [0, -1], [0, 0]];
    let demands: Vec<_> = coords
        .iter()
        .flat_map(|&c| {
            (0..=4)
                .rev()
                .map(move |level| (Key::at(c, level), level == 0))
        })
        .collect();
    let signatures = |value| {
        Signatures::from_iter(demands.iter().map(|&(k, f)| {
            (
                k,
                Signature {
                    page: blake3::hash(&[value]),
                    full: f.then(|| blake3::hash(&[value, 1])),
                },
            )
        }))
    };
    let old = signatures(1);
    let next = signatures(2);
    let budget = TerrainHierarchyBudget {
        slots: 42,
        reserve: 2,
        full_reserve: 2,
        ..Default::default()
    };
    let mut slots = TerrainSlotPool::new(budget.slots);
    let mut full = TerrainSlotPool::new(10);
    let window = Window::ordered(&demands, budget, &slots, &full, demands.iter().copied()).unwrap();
    assert_eq!((window.pages.len(), window.full.len()), (20, 4));
    stage_slots(&mut slots, &window.pages, 0, 2).unwrap();
    full.set_group(&coords, 0, 1, || Ok(())).unwrap();
    full.set_group(&coords, 5, 2, || Ok(())).unwrap();
    assert_eq!(full.free_count(), 2);
    let active = coords.map(|c| full.active_slot(c).unwrap());
    let ready =
        |s: &mut _, f: &mut _, capacity| stage_replacements(s, f, &old, &next, 6, budget, capacity);
    // A genuinely impossible second window must not spin forever on Busy.
    assert!(ready(&mut slots.clone(), &mut full.clone(), 6).is_err());
    for (frame, upload) in [(4, 2), (5, 0)] {
        let mut pending = full.clone();
        pending.reclaim(frame, upload);
        assert!(!ready(&mut slots.clone(), &mut pending, 10).unwrap());
        assert_eq!(coords.map(|c| full.active_slot(c).unwrap()), active);
    }
    full.reclaim(5, 1);
    assert!(ready(&mut slots, &mut full, 10).unwrap());
    assert_eq!(
        stage_slots(&mut slots, &window.pages, 6, 3).unwrap().len(),
        20
    );
    assert_eq!(stage_slots(&mut full, &window.full, 6, 3).unwrap().len(), 4);
    assert!(
        coords
            .iter()
            .all(|c| !active.contains(&full.active_slot(*c).unwrap()))
    );
    assert_eq!((slots.free_count(), full.free_count()), (2, 2));
    assert_eq!((slots.retired_count(), full.retired_count()), (20, 4));
    assert_eq!(full.free_after_reclaim(6, 1), 2);
    assert_eq!(full.free_after_reclaim(6, 2), 6);
}

#[test]
fn terrain_snapshot_zero_byte_removal_still_checks_undo_and_the_last_read_fence() {
    let root = key(0, 4);
    let leaf = key(0, 0);
    for cancel in [true, false] {
        let mut slots = TerrainSlotPool::new(6);
        let mut full = TerrainSlotPool::new(3);
        slots.set_group(&[root, leaf], 0, 1, || Ok(())).unwrap();
        full.set_group(&[leaf.coord], 0, 1, || Ok(())).unwrap();
        let guard = TerrainUploadGuard::default();
        let mut p = Publication {
            replacement: Some(Replacement {
                guard: guard.clone(),
                revision: Arc::new(()),
            }),
            signatures: Signatures::new(),
            serial: 2,
            prior_retired: [0; 2],
            previous_upload: 1,
            slots: slots.clone(),
            full_slots: full.clone(),
            pages: Pages::new(),
            new_full: vec![],
            refused: 0,
            dropped_roots: 0,
        };
        let window = Window::ordered(
            &[(root, false)],
            TerrainHierarchyBudget::default(),
            &slots,
            &full,
            std::iter::once((root, false)),
        )
        .unwrap();
        // Both added lists are empty. The real renderer skips submission and
        // calls the same install gate directly, without a new upload fence.
        assert!(
            stage_slots(&mut p.slots, &window.pages, 9, 2)
                .unwrap()
                .is_empty()
        );
        assert!(
            stage_slots(&mut p.full_slots, &window.full, 9, 2)
                .unwrap()
                .is_empty()
        );
        if cancel {
            guard.invalidate();
        }
        assert_eq!(p.install_slots(&mut slots, &mut full), !cancel);
        assert_eq!(slots.active_slot(root), Some(0));
        assert_eq!(slots.active_slot(leaf).is_some(), cancel);
        assert_eq!(full.active_slot(leaf.coord).is_some(), cancel);
        assert_eq!(full.free_after_reclaim(8, 1), 2);
        assert_eq!(full.free_after_reclaim(9, 1), if cancel { 2 } else { 3 });
    }
}
