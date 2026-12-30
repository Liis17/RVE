//! Real loose RVTC sources. No window, renderer, physics worker or Vulkan loader.
use super::*;
use crate::scene_edit::{EditorScene, no_prefabs};
use crate::terrain_brush::{Tool, tests::brush};
use engine_terrain::{FarRegionCoord, TerrainLayer};

pub(crate) const PATH: &str = "land.rveterrain";
pub(crate) const SCENE: &str = "[[assets]]\npath='/land.rveterrain'\n[[objects]]\nid='earth'\nstatic=true\n[objects.terrain]\nterrain='/land.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n";
pub(crate) struct Files {
    pub assets: PathBuf,
}
impl Drop for Files {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.assets.parent().unwrap());
    }
}
pub(crate) fn grid(side: i32, stride: i32) -> Vec<ChunkCoord> {
    let half = side / 2;
    (0..side)
        .flat_map(move |x| {
            (0..side).map(move |z| ChunkCoord::new((x - half) * stride, (z - half) * stride))
        })
        .collect()
}
impl Files {
    pub fn new(coords: Vec<ChunkCoord>) -> Self {
        let root = std::env::temp_dir().join(format!(
            "rve-paged-{}-{}",
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let files = Self {
            assets: root.join("Assets"),
        };
        fs::create_dir_all(files.assets.join("land.chunks")).unwrap();
        let mut desc = TerrainDesc::new(vec![
            TerrainLayer::new(0, "Ground", "ground.png"),
            TerrainLayer::new(1, "Sand", "sand.png"),
        ]);
        desc.chunks = coords;
        fs::write(files.assets.join(PATH), desc.to_toml().unwrap()).unwrap();
        for &c in &desc.chunks {
            files.write(&TerrainChunk::new(c, 0).unwrap());
        }
        files
    }
    pub fn chunk(&self, c: ChunkCoord) -> PathBuf {
        self.assets.join(
            TerrainDesc::chunk_path(&VirtualPath::parse(PATH).unwrap(), c)
                .unwrap()
                .as_str()
                .trim_start_matches('/'),
        )
    }
    pub fn region(&self, c: ChunkCoord) -> PathBuf {
        self.assets.join(
            TerrainDesc::far_region_path(&VirtualPath::parse(PATH).unwrap(), FarRegionCoord::of(c))
                .unwrap()
                .as_str()
                .trim_start_matches('/'),
        )
    }
    pub fn write(&self, chunk: &TerrainChunk) {
        fs::write(self.chunk(chunk.coord()), chunk.encode().unwrap()).unwrap();
    }
    pub fn open_as(&self, text: &str) -> EditorScene {
        let mut scene = EditorScene::parse(
            VirtualPath::parse("main.rvescene").unwrap(),
            text,
            no_prefabs(),
        )
        .unwrap();
        scene.load_terrains(&self.assets).unwrap();
        scene
    }
    pub fn open(&self) -> EditorScene {
        self.open_as(SCENE)
    }
}
fn pages(scene: &EditorScene) -> &Arc<Pages> {
    scene.terrain_for_object("earth").unwrap().pages().unwrap()
}
fn digest(scene: &EditorScene, c: ChunkCoord) -> [u8; 32] {
    pages(scene).read(c).unwrap().content_hash()
}
fn corner(scene: &EditorScene) -> [[u8; 32]; 4] {
    [(-1, -1), (-1, 0), (0, -1), (0, 0)].map(|(x, z)| digest(scene, ChunkCoord::new(x, z)))
}
fn raise(scene: &mut EditorScene) {
    scene
        .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.], [0.25, -0.125]])
        .unwrap();
}
fn evict(scene: &EditorScene) {
    let p = pages(scene);
    for &c in &p.desc().chunks {
        if c.x.abs() > 1 || c.z.abs() > 1 {
            p.read(c).unwrap();
        }
    }
    assert!(p.resident(ChunkCoord::new(0, 0)).is_none());
    assert_eq!(p.metrics().2, pages::CACHE_PAGES as u64);
}
#[test]
fn terrain_contour_distinguishes_a_gap_pending_and_a_damaged_source() {
    use std::task::Poll;
    let files = Files::new(grid(9, 2));
    let scene = files.open();
    let entry = scene.terrain_for_object("earth").unwrap();
    let edge = entry.desc().cell_size * 256.;
    assert_eq!(entry.local_height(edge * 1.5, 1.), Poll::Ready(Ok(None)));
    let broken = files.chunk(ChunkCoord::new(2, 0));
    fs::write(&broken, b"broken").unwrap();
    for x in [1., edge * 2.5] {
        assert_eq!(entry.local_height(x, 1.), Poll::Pending);
        let start = std::time::Instant::now();
        let result = loop {
            if let Poll::Ready(value) = entry.local_height(x, 1.) {
                break value;
            }
            assert!(start.elapsed().as_secs() < 10);
            std::thread::yield_now();
        };
        if x < edge {
            assert_eq!(result, Ok(Some(0.)));
        } else {
            let error = result.unwrap_err();
            assert!(error.contains("c_2_0.rvetchunk"), "{error}");
        }
    }
}

#[test]
fn paged_manifest_additions_undo_across_eviction_and_save() {
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    let path = pages(&scene).desc().clone();
    let topology = pages(&scene).area.clone();
    raise(&mut scene);
    let raised = corner(&scene);
    scene
        .add_terrain_layer_by_path(PATH, TerrainLayer::new(3, "Clay", "clay.png"))
        .unwrap();
    assert!(Arc::ptr_eq(&topology, &pages(&scene).area));
    let mut with_grass = pages(&scene).desc().clone();
    with_grass
        .foliage_types
        .push(engine_terrain::TerrainFoliageType::new(0, "Grass"));
    scene
        .set_terrain_manifest_by_path(PATH, with_grass.clone(), None)
        .unwrap();
    assert!(
        scene
            .set_terrain_manifest_by_path(PATH, path.clone(), None)
            .is_err()
    );
    evict(&scene);
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(scene.undo());
    assert!(pages(&scene).desc().foliage_types.is_empty());
    assert!(scene.undo());
    assert_eq!(pages(&scene).desc(), &path);
    assert_eq!(corner(&scene), raised);
    assert!(scene.undo());
    assert_ne!(corner(&scene), raised);
    for _ in 0..3 {
        assert!(scene.redo());
    }
    assert_eq!(pages(&scene).desc(), &with_grass);
    assert_eq!(corner(&scene), raised);
}

#[test]
fn terrain_warm_save_is_local_and_preserves_the_original_manifest() {
    let files = Files::new(grid(33, 4));
    let manifest = files.assets.join(PATH);
    let original = format!(
        "# Keep this comment\n{}",
        fs::read_to_string(&manifest).unwrap()
    );
    fs::write(&manifest, &original).unwrap();
    let mut scene = files.open();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let c = ChunkCoord::new(0, 0);
    let old = pages(&scene).clone();
    let hash = digest(&scene, c);
    for pass in 1..=2 {
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[47., 59.]])
            .unwrap();
        let hash_after = digest(&scene, c);
        let previous = scene.terrains().expected_writes.clone();
        assert_eq!(pages(&scene).unsaved_edits(), 1);
        let count = old.lookups();
        let source = old.metrics().0;
        let start = std::time::Instant::now();
        // Same worker snapshot and acceptance as a normal document Save.
        let mut snapshot = scene.terrains().clone();
        snapshot.save_dirty(&files.assets).unwrap();
        scene.terrains_mut().accept_save(snapshot).unwrap();
        let elapsed = start.elapsed();
        let lookups = old.lookups() - count;
        let reads = old.metrics().0 - source;
        let writes = &scene.terrains().expected_writes;
        let payloads = writes
            .iter()
            .filter(|(p, fp)| fp.is_some() && previous.get(*p) != Some(*fp))
            .collect::<Vec<_>>();
        let bytes = payloads
            .iter()
            .map(|(_, fp)| fp.as_ref().unwrap().len)
            .sum::<usize>();
        assert_eq!(payloads.len(), 2);
        assert_eq!(pages(&scene).unsaved_edits(), 0);
        eprintln!(
            "warm Save {pass}: {elapsed:?}, pages={lookups}, source reads={reads}, expected bytes={bytes}"
        );
        assert!(
            lookups <= 40,
            "a 16-member region must not visit all 1089 records, got {lookups}"
        );
        assert_eq!(reads, 0);
        assert_eq!(fs::read_to_string(&manifest).unwrap(), original);
        assert!(!writes.contains_key(PATH));
        assert_eq!(digest(&scene, c), hash_after);
        assert_eq!(old.read(c).unwrap().content_hash(), hash);
    }
    assert!(scene.undo());
    assert!(scene.undo());
    assert_eq!(digest(&scene, c), hash);
    assert!(scene.redo());
    assert_ne!(digest(&scene, c), hash);
}

#[test]
fn four_chunk_stroke_survives_eviction_save_undo_redo_and_an_unchanged_rescan() {
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    let original = corner(&scene);
    let retained = pages(&scene).clone();
    raise(&mut scene);
    let raised = corner(&scene);
    assert!(original.iter().zip(raised).all(|(a, b)| a != &b));
    evict(&scene);
    assert_eq!(corner(&scene), raised);
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let own = scene.terrains_mut().take_expected_writes();
    assert_eq!(
        own.iter()
            .filter(|(p, v)| p.ends_with(".rvetchunk") && v.is_some())
            .count(),
        4
    );
    scene.terrains_mut().register_expected_writes(own);
    assert_eq!(corner(&files.open()), raised);
    assert_eq!(
        retained.read(ChunkCoord::new(0, 0)).unwrap().content_hash(),
        original[3]
    );
    let rescan = AssetChanges {
        rescan: true,
        ..Default::default()
    };
    assert!(
        scene
            .terrains_mut()
            .inspect_changes(&rescan, &files.assets)
            .1
            .is_empty()
    );
    assert!(scene.undo());
    assert!(scene.terrains().is_dirty());
    assert_eq!(corner(&scene), original);
    assert!(!scene.can_undo());
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert_eq!(corner(&files.open()), original);
    assert!(scene.redo());
    evict(&scene);
    assert_eq!(corner(&scene), raised);
    assert!(scene.undo());
    assert_eq!(corner(&scene), original);
}

#[test]
fn failed_dab_cancellation_and_external_replacement_preserve_old_state_and_history() {
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    let original = corner(&scene);
    scene.begin_terrain_stroke(0).unwrap();
    scene
        .update_terrain_stroke(brush(Tool::Raise), [0., 0.])
        .unwrap();
    assert!(
        scene
            .update_terrain_stroke(brush(Tool::Raise), [f64::NAN, 0.])
            .is_err()
    );
    assert_eq!(corner(&scene), original);
    assert!(!scene.terrain_stroke_active());
    assert!(!scene.can_undo());
    raise(&mut scene);
    let raised = corner(&scene);
    let stop = Arc::new(SaveControl::new(None));
    assert!(stop.cancel());
    assert!(
        scene
            .terrains_mut()
            .save_controlled(&files.assets, stop)
            .unwrap_err()
            .contains("cancelled")
    );
    assert_eq!(corner(&files.open()), original);
    let c = ChunkCoord::new(0, 0);
    let mut external = TerrainChunk::new(c, 0).unwrap();
    external.set_height_q(7, 7, 67).unwrap();
    files.write(&external);
    let e = scene.terrains_mut().save_dirty(&files.assets).unwrap_err();
    assert!(e.contains(".rvetchunk") && e.contains("externally"), "{e}");
    assert_eq!(
        fs::read(files.chunk(c)).unwrap(),
        external.encode().unwrap()
    );
    assert_eq!(corner(&scene), raised);
    assert!(scene.terrains().is_dirty());
    assert!(scene.undo());
    assert_eq!(corner(&scene), original);
}

#[test]
fn an_unloaded_cardinal_or_diagonal_neighbor_is_not_a_gap() {
    let mut coords = grid(9, 1);
    let c = ChunkCoord::new(-2, 0);
    coords.retain(|v| *v != c);
    let files = Files::new(coords);
    let mut scene = files.open();
    let neighbor = ChunkCoord::new(-1, 1);
    assert!(pages(&scene).resident(neighbor).is_none());
    assert!(scene.add_terrain_chunk("earth", neighbor).is_err());
    let at = pages(&scene).desc().cell_size * 256.;
    scene
        .apply_terrain_brush_path(0, brush(Tool::Raise), [[-at, at]])
        .unwrap();
    evict(&scene);
    scene.add_terrain_chunk("earth", c).unwrap();
    let height = pages(&scene)
        .read(neighbor)
        .unwrap()
        .height_q(0, 0)
        .unwrap();
    assert!(height > 0);
    assert_eq!(
        pages(&scene).read(c).unwrap().height_q(256, 256),
        Some(height)
    );
    scene.remove_terrain_chunk("earth", neighbor).unwrap();
    assert!(!pages(&scene).contains(neighbor));
    assert!(scene.undo());
    assert_eq!(
        pages(&scene).read(neighbor).unwrap().height_q(0, 0),
        Some(height)
    );
    assert!(scene.undo());
    assert!(!pages(&scene).contains(c));
    assert!(scene.undo());
    assert_eq!(
        pages(&scene).read(neighbor).unwrap().height_q(0, 0),
        Some(0)
    );
}

#[test]
fn damaged_source_names_the_file_and_an_interrupted_version_cleans_up_only_its_own_bytes() {
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    let c = ChunkCoord::new(4, 4);
    fs::write(files.chunk(c), b"bad source").unwrap();
    raise(&mut scene);
    let previous = corner(&scene);
    let err = scene.remove_terrain_layer_by_path(PATH, 1).unwrap_err();
    assert!(err.contains(".rvetchunk"), "{err}");
    assert_eq!(corner(&scene), previous);
    assert!(scene.undo());
    let cache = files
        .assets
        .parent()
        .unwrap()
        .join(".rve/editor/terrain-versions");
    let other = cache.join("owned-by-another-document");
    fs::write(&other, b"other").unwrap();
    let desc = pages(&scene).desc().clone();
    drop(scene);
    let mut writer = pages::VersionWriter::new(&files.assets, PATH, desc).unwrap();
    writer.push(&TerrainChunk::new(c, 0).unwrap()).unwrap();
    assert!(writer.finish().is_err());
    assert_eq!(fs::read(&other).unwrap(), b"other");
    assert_eq!(fs::read_dir(cache).unwrap().count(), 1);
}

#[test]
fn crossing_the_legacy_boundary_in_both_directions_is_one_recoverable_file_set() {
    let files = Files::new(grid(32, 1));
    let mut scene = files.open();
    let path = VirtualPath::parse(PATH).unwrap();
    let legacy = files.assets.join(far_relative_path(&path).unwrap());
    let extra = ChunkCoord::new(-17, 3);
    let old = pages(&scene).clone();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(legacy.exists());
    assert!(!files.region(extra).exists());
    scene.add_terrain_chunk("earth", extra).unwrap();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(!legacy.exists());
    assert!(files.region(extra).exists());
    assert!(files.chunk(extra).exists());
    assert!(files.region(ChunkCoord::new(0, 0)).exists());
    // The region (-1,0) will be rebuilt by the brush anyway. A stale
    // *different* member on its opposite edge also affects the extra region.
    let stale = ChunkCoord::new(-16, 3);
    let original = fs::read(files.chunk(stale)).unwrap();
    let mut external = TerrainChunk::new(stale, 0).unwrap();
    external.set_height_q(1, 64, 17).unwrap();
    files.write(&external);
    let mut cold = files.open();
    raise(&mut cold);
    let (writes, _, _) =
        save::serialized_changes(&files.assets, cold.terrain_for_object("earth").unwrap()).unwrap();
    assert!(
        writes
            .iter()
            .any(|(name, _)| files.assets.join(name) == files.region(extra))
    );
    drop((writes, cold));
    fs::write(files.chunk(stale), original).unwrap();
    let retained = pages(&scene).clone();
    let bytes = retained.read(extra).unwrap().encode().unwrap();
    scene.terrains_mut().take_expected_writes();
    raise(&mut scene);
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let writes = scene.terrains_mut().take_expected_writes();
    assert_eq!(
        writes
            .iter()
            .filter(|(path, fp)| fp.is_some() && path.ends_with(".rvetfar"))
            .count(),
        4
    );
    assert_eq!(
        writes
            .iter()
            .filter(|(path, fp)| fp.is_some() && path.ends_with(".rvetchunk"))
            .count(),
        4
    );
    assert!(scene.undo());
    assert!(scene.undo());
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(legacy.exists());
    assert!(!files.region(extra).exists());
    assert!(!files.region(ChunkCoord::new(0, 0)).exists());
    assert!(!files.chunk(extra).exists());
    assert_eq!(retained.read(extra).unwrap().encode().unwrap(), bytes);
    assert_eq!(
        old.read(ChunkCoord::new(0, 0)).unwrap().content_hash(),
        corner(&scene)[3]
    );
    assert_eq!(pages(&files.open()).desc().chunks.len(), 1024);
}

#[test]
fn a_renamed_manifest_keeps_pinned_bytes_and_resolves_unknown_pages_at_the_new_path() {
    let files = Files::new(grid(9, 17));
    let mut scene = files.open();
    let retained = pages(&scene).clone();
    let a = ChunkCoord::new(0, 0);
    let b = ChunkCoord::new(17, 17);
    let hash = retained.read(a).unwrap().content_hash();
    assert_eq!(retained.metrics().0, 1);
    fs::rename(
        files.assets.join(PATH),
        files.assets.join("moved.rveterrain"),
    )
    .unwrap();
    fs::rename(
        files.assets.join("land.chunks"),
        files.assets.join("moved.chunks"),
    )
    .unwrap();
    let remap = crate::asset_refs::PathRemap::new(PATH, "moved.rveterrain");
    scene.follow_rename(&remap, true).unwrap();
    scene.remap_asset_paths(&remap, true).unwrap();
    assert_eq!(pages(&scene).read(b).unwrap().coord(), b);
    assert_eq!(retained.read(a).unwrap().content_hash(), hash);
    assert_eq!(retained.metrics().0, 2);
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(!files.assets.join("land.chunks").exists());
    assert!(files.assets.join("moved.chunks/far.rvetfar").is_file());
}

#[test]
fn same_size_edits_and_unexpected_new_targets_are_never_accepted_as_own_writes() {
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    raise(&mut scene);
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let mut own = AssetChanges::default();
    for p in scene.terrains().expected_writes.keys() {
        own.paths.insert(VirtualPath::parse(p).unwrap());
    }
    own.directory_paths
        .insert(VirtualPath::parse("land.chunks").unwrap());
    assert!(scene.terrains().watch_in_background(&own));
    let (external, affected, far) = scene.terrains_mut().inspect_changes(&own, &files.assets);
    assert!(external.is_empty() && affected.is_empty() && far.is_empty());
    // A directory notification can coalesce an expected write with an
    // unrelated external edit. The latter isn't in the expected map.
    let directory = AssetChanges {
        directory_paths: own.directory_paths.clone(),
        ..Default::default()
    };
    let path = files.chunk(ChunkCoord::new(4, 4));
    let before = fs::read(&path).unwrap();
    let mut replacement = before.clone();
    replacement[0] ^= 1;
    fs::write(&path, &replacement).unwrap();
    let (external, affected, _) = scene
        .terrains_mut()
        .inspect_changes(&directory, &files.assets);
    assert_eq!(affected, BTreeSet::from([0]));
    assert_eq!(external.directory_paths, directory.directory_paths);
    fs::write(&path, before).unwrap();
    let rescan = AssetChanges {
        rescan: true,
        ..Default::default()
    };
    let (_, affected, _) = scene.terrains_mut().inspect_changes(&rescan, &files.assets);
    assert!(affected.is_empty());
    let c = ChunkCoord::new(-1, -1);
    let path = files.chunk(c);
    let original = fs::read(&path).unwrap();
    let mut damaged = original.clone();
    let last = damaged.len() - 1;
    damaged[last] ^= 1;
    fs::write(&path, &damaged).unwrap();
    let (_, affected, _) = scene.terrains_mut().inspect_changes(&own, &files.assets);
    assert_eq!(affected, BTreeSet::from([0]));
    scene.terrains_mut().invalidate_derivatives(&affected);
    assert!(scene.terrains_mut().save_dirty(&files.assets).is_err());
    assert!(scene.can_undo());
    assert_eq!(fs::read(&path).unwrap(), damaged);
    fs::write(&path, &original).unwrap();
    // Establish a trusted baseline so the next worker goes all the way
    // through staging and encounters the conflict at the commit boundary.
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let extra = ChunkCoord::new(5, 0);
    scene.add_terrain_chunk("earth", extra).unwrap();
    files.write(&TerrainChunk::new(extra, 1).unwrap());
    let external = fs::read(files.chunk(extra)).unwrap();
    let edited = digest(&scene, extra);
    // The application accepts the worker snapshot even on failure because
    // another resource may already have committed. Retry before any event.
    for _ in 0..2 {
        let mut worker = scene.terrains().clone();
        let error = worker.save_dirty(&files.assets).unwrap_err();
        scene.terrains_mut().accept_save(worker).unwrap();
        assert!(error.contains("externally"), "{error}");
        assert_eq!(fs::read(files.chunk(extra)).unwrap(), external);
        assert!(scene.terrains().is_dirty() && scene.can_undo());
    }
    let mut event = AssetChanges::default();
    let name = TerrainDesc::chunk_path(&VirtualPath::parse(PATH).unwrap(), extra).unwrap();
    event.paths.insert(name.clone());
    let (changes, affected, _) = scene.terrains_mut().inspect_changes(&event, &files.assets);
    assert!(changes.paths.contains(&name));
    let (coalesced, slots, _) = scene
        .terrains_mut()
        .inspect_changes(&directory, &files.assets);
    assert_eq!(coalesced.directory_paths, directory.directory_paths);
    assert_eq!(slots, BTreeSet::from([0]));
    assert_eq!(affected, slots);
    fs::remove_file(files.chunk(extra)).unwrap();
    let mut worker = scene.terrains().clone();
    worker.save_dirty(&files.assets).unwrap();
    scene.terrains_mut().accept_save(worker).unwrap();
    assert_eq!(digest(&files.open(), extra), edited);
    assert!(!scene.terrains().is_dirty() && scene.undo());
}

#[test]
fn failed_terrain_save_keeps_earlier_commits_and_only_filters_its_temporary_files() {
    let files = Files::new(grid(2, 1));
    let mut scene = files.open();
    raise(&mut scene);
    let source = ChunkCoord::new(0, 0);
    let before = fs::read(files.chunk(source)).unwrap();
    let albedo = VirtualPath::parse("other.png").unwrap();
    scene
        .create_terrain(
            VirtualPath::parse("other.rveterrain").unwrap(),
            albedo.clone(),
            b"my texture".to_vec(),
            [0.; 3],
        )
        .unwrap();
    let target = files.assets.join(albedo.as_str());
    fs::write(&target, b"external").unwrap();
    let mut worker = scene.terrains().clone();
    let error = worker.save_dirty(&files.assets).unwrap_err();
    assert!(error.contains("other.png"), "{error}");
    scene.terrains_mut().accept_save(worker).unwrap();
    let saved = fs::read(files.chunk(source)).unwrap();
    assert_ne!(saved, before);
    assert!(!scene.terrains().by_slot(0).unwrap().is_dirty());
    assert!(scene.terrains().by_slot(1).unwrap().is_dirty());
    let mut batch = AssetChanges::default();
    batch.paths.insert(albedo.clone());
    batch
        .paths
        .insert(TerrainDesc::chunk_path(&VirtualPath::parse(PATH).unwrap(), source).unwrap());
    let temporary = scene.terrains().clone().take_expected_writes();
    let mut includes_failed_temporary = false;
    for path in temporary.keys().filter(|p| is_save_temporary(p)) {
        includes_failed_temporary |= path.starts_with("other.");
        batch.paths.insert(VirtualPath::parse(path).unwrap());
    }
    assert!(includes_failed_temporary);
    let (external, affected, _) = scene.terrains_mut().inspect_changes(&batch, &files.assets);
    assert!(affected.is_empty());
    assert_eq!(external.paths.len(), 1);
    assert!(external.paths.contains(&albedo));
    assert_eq!(fs::read(&target).unwrap(), b"external");
    fs::remove_file(&target).unwrap();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"my texture");
    assert_eq!(fs::read(files.chunk(source)).unwrap(), saved);
    assert!(!scene.terrains().is_dirty() && scene.can_undo());
}

#[cfg(target_os = "macos")]
pub(crate) fn peak_rss() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: getrusage initializes the supplied storage on success. Darwin
    // reports maximum resident set size in bytes, for this process only.
    unsafe {
        assert_eq!(libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()), 0);
        usage.assume_init().ru_maxrss as u64
    }
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn peak_rss() -> u64 {
    0
}

fn saved_bytes(scene: &EditorScene) -> usize {
    scene
        .terrains()
        .expected_writes
        .values()
        .flatten()
        .map(|fp| fp.len)
        .sum()
}

fn apply_and_save(files: &Files, scene: &mut EditorScene, kind: crate::terrain_generate::Kind) {
    use crate::terrain_generate::{Input, Status, TerrainGenerateManager};
    use std::time::Instant;
    let previous = scene
        .terrain_for_object("earth")
        .unwrap()
        .desc()
        .chunks
        .len();
    let before = scene
        .terrain_for_object("earth")
        .unwrap()
        .data()
        .read(ChunkCoord::new(0, 0))
        .unwrap()
        .content_hash();
    let mut manager = TerrainGenerateManager::default();
    let input = Input::capture(scene, 0, files.assets.clone()).unwrap();
    let summary = input.summary(kind);
    let start = Instant::now();
    manager.start(scene, input, kind).unwrap();
    manager.finish_for_tests(scene);
    assert!(
        matches!(manager.status(), Status::Done(_)),
        "{:?}",
        manager.status()
    );
    assert_eq!(
        pages(scene).desc().chunks.len(),
        summary.created + summary.overwritten
    );
    let n = pages(scene).desc().chunks.len();
    let after = digest(scene, ChunkCoord::new(0, 0));
    assert!(scene.undo());
    let entry = scene.terrain_for_object("earth").unwrap();
    assert_eq!(entry.desc().chunks.len(), previous);
    assert_eq!(
        entry
            .data()
            .read(ChunkCoord::new(0, 0))
            .unwrap()
            .content_hash(),
        before
    );
    assert!(scene.redo());
    assert_eq!(digest(scene, ChunkCoord::new(0, 0)), after);
    eprintln!(
        "editor {kind:?} {n} with undo/redo {:?} peak_rss={} version_io={:?}",
        start.elapsed(),
        peak_rss(),
        pages::version_io()
    );
    let start = Instant::now();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let bytes = saved_bytes(scene);
    let regions = fs::read_dir(files.assets.join("land.chunks/far"))
        .unwrap()
        .count();
    assert_eq!(pages(scene).coverage.regions().count(), regions);
    assert!(!files.assets.join("land.chunks/far.rvetfar").exists());
    let saved = files.open();
    assert_eq!(pages(&saved).metrics().0, 0);
    assert_eq!(pages(&saved).desc().chunks.len(), n);
    assert_eq!(digest(&saved, ChunkCoord::new(0, 0)), after);
    eprintln!(
        "editor {kind:?} {n} save+reopen {:?} regions={regions} payload_bytes={bytes} peak_rss={} source_read_calls_bytes_cache_peak={:?} version_io={:?}",
        start.elapsed(),
        peak_rss(),
        pages(scene).metrics(),
        pages::version_io()
    );
    assert!(pages(scene).metrics().2 <= pages::CACHE_PAGES as u64);
}

#[test]
#[ignore = "explicit large-world editor generation, undo, save and reopen"]
fn terrain_editor_generate_dense_4096() {
    use engine_terrain_gen::Grid;
    let files = Files::new(vec![ChunkCoord::new(0, 0)]);
    let mut scene = files.open();
    let settings = GeneratorSettings {
        grid: Some(Grid {
            origin: [-32, -32],
            size: [64; 2],
        }),
        ..Default::default()
    };
    scene
        .set_terrain_generator_by_path(PATH, GeneratorState::Loaded(settings), None)
        .unwrap();
    apply_and_save(&files, &mut scene, crate::terrain_generate::Kind::Generate);
    assert_eq!(pages(&scene).desc().chunks.len(), 4096);
}

#[test]
#[ignore = "explicit large-world sparse rule application, undo, save and reopen"]
fn terrain_editor_apply_sparse_4096() {
    use crate::terrain_generate::{Input, Kind};
    let files = Files::new(grid(64, 17));
    let mut scene = files.open();
    let settings = GeneratorSettings {
        layers: vec![engine_terrain_gen::LayerRule {
            layer: 1,
            ..Default::default()
        }],
        ..Default::default()
    };
    scene
        .set_terrain_generator_by_path(PATH, GeneratorState::Loaded(settings), None)
        .unwrap();
    let i = Input::capture(&scene, 0, files.assets.clone()).unwrap();
    assert_eq!(i.grid().chunk_count().unwrap(), 1_149_184);
    assert_eq!(i.summary(Kind::Generate).created, 1_149_184 - 4096);
    assert_eq!(i.summary(Kind::Layers).created, 0);
    let source = pages(&scene).clone();
    apply_and_save(&files, &mut scene, Kind::Layers);
    let target = pages(&scene);
    assert_eq!(target.desc().chunks.len(), 4096);
    assert!(!target.contains(ChunkCoord::new(1, 0)));
    assert_ne!(
        target.read(ChunkCoord::new(0, 0)).unwrap().content_hash(),
        source.read(ChunkCoord::new(0, 0)).unwrap().content_hash()
    );
    eprintln!(
        "sparse input source_read_calls_bytes_cache_peak={:?}",
        source.metrics()
    );
}

#[test]
fn background_layer_and_foliage_removal_are_cancellable_and_preserve_holes() {
    use crate::terrain_generate::{Input, Kind, Status, TerrainGenerateManager};
    let files = Files::new(grid(9, 17));
    let path = files.assets.join(PATH);
    let mut desc = TerrainDesc::from_toml(&fs::read_to_string(&path).unwrap()).unwrap();
    desc.foliage_types
        .push(engine_terrain::TerrainFoliageType::new(3, "Grass"));
    fs::write(path, desc.to_toml().unwrap()).unwrap();
    fs::write(files.assets.join(generator_path(PATH)), "bad settings ;").unwrap();
    let mut scene = files.open();
    let mut manager = TerrainGenerateManager::default();
    let start = |manager: &mut TerrainGenerateManager, scene: &mut EditorScene, kind| {
        let input = Input::for_action(scene, 0, files.assets.clone(), kind).unwrap();
        manager.start(scene, input, kind).unwrap();
    };
    let original = pages(&scene).clone();
    let kind = Kind::RemoveLayer(0);
    start(&mut manager, &mut scene, kind);
    manager.cancel();
    manager.finish_for_tests(&mut scene);
    assert_eq!(pages(&scene).desc(), &desc);
    assert!(!scene.can_undo());
    start(&mut manager, &mut scene, kind);
    manager.finish_for_tests(&mut scene);
    assert!(
        matches!(manager.status(), Status::Done(_)),
        "{:?}",
        manager.status()
    );
    assert!(pages(&scene).shares_cache(&original));
    let next = pages(&scene).desc();
    assert_eq!(next.layers, &desc.layers[1..]);
    assert_eq!(next.chunks, desc.chunks);
    assert!(!pages(&scene).contains(ChunkCoord::new(-1, 0)));
    assert!(scene.undo());
    assert_eq!(pages(&scene).desc(), &desc);
    assert!(scene.redo());
    start(&mut manager, &mut scene, Kind::RemoveFoliage(3));
    manager.finish_for_tests(&mut scene);
    assert!(
        matches!(manager.status(), Status::Done(_)),
        "{:?}",
        manager.status()
    );
    assert!(pages(&scene).shares_cache(&original));
    assert!(pages(&scene).desc().foliage_types.is_empty());
    assert!(scene.undo());
    assert_eq!(pages(&scene).desc().foliage_types, desc.foliage_types);
}

#[test]
fn paged_to_small_generation_reuses_identical_source_and_remains_savable() {
    use crate::terrain_generate::{Input, Kind, Status, TerrainGenerateManager};
    use engine_terrain_gen::{BaseSettings, ErosionSettings, Grid, NoiseSettings};
    let files = Files::new(grid(9, 1));
    let mut scene = files.open();
    let settings = GeneratorSettings {
        grid: Some(Grid {
            origin: [0, 0],
            size: [1; 2],
        }),
        base: BaseSettings::Noise(NoiseSettings {
            amplitude: 0.,
            ..Default::default()
        }),
        erosion: ErosionSettings {
            enabled: false,
            ..Default::default()
        },
        ..Default::default()
    };
    scene
        .set_terrain_generator_by_path(PATH, GeneratorState::Loaded(settings), None)
        .unwrap();
    let input = Input::capture(&scene, 0, files.assets.clone()).unwrap();
    let mut m = TerrainGenerateManager::default();
    m.start(&mut scene, input, Kind::Generate).unwrap();
    m.finish_for_tests(&mut scene);
    assert!(matches!(m.status(), Status::Done(_)), "{:?}", m.status());
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert!(scene.terrain_for_object("earth").unwrap().small().is_some());
    scene
        .apply_terrain_brush_path(0, brush(Tool::Raise), [[1., 1.]])
        .unwrap();
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    let saved = files.open();
    assert!(
        saved
            .terrain_for_object("earth")
            .unwrap()
            .small()
            .unwrap()
            .height_at(1., 1.)
            .unwrap()
            > 0.
    );
    assert!(scene.undo());
    assert!(scene.undo());
    scene.terrains_mut().save_dirty(&files.assets).unwrap();
    assert_eq!(pages(&files.open()).desc().chunks.len(), 81);
}

#[test]
fn a_stroke_crosses_a_real_gap_but_an_unreadable_listed_chunk_rolls_back() {
    let mut coords = grid(9, 1);
    coords.retain(|c| c.x != 0);
    let files = Files::new(coords);
    let mut scene = files.open();
    let change = brush(Tool::Raise);
    let points = [[-2., 24.], [100., 24.], [260., 24.]];
    let left = ChunkCoord::new(-1, 0);
    let right = ChunkCoord::new(1, 0);
    let before = digest(&scene, left);
    let result = scene.apply_terrain_brush_path(0, change, points).unwrap();
    assert!(result.coords().contains(&left) && result.coords().contains(&right));
    assert!(!pages(&scene).contains(ChunkCoord::new(0, 0)));
    assert!(scene.undo());
    assert_eq!(digest(&scene, left), before);
    let mut scene = files.open();
    fs::write(files.chunk(right), b"broken").unwrap();
    let error = scene
        .apply_terrain_brush_path(0, change, points)
        .unwrap_err();
    assert!(error.contains("c_1_0.rvetchunk"), "{error}");
    assert_eq!(digest(&scene, left), before);
    assert!(!scene.is_dirty() && !scene.can_undo());
}
