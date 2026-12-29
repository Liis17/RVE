use super::*;
use crate::terrain_stream::state::{ChunkRead, ChunkReader};
use engine_resources::ResourceError;
use engine_scene_render::{
    TerrainImage, TerrainLayerImages, terrain_layer_maps, terrain_render_desc,
};
use engine_terrain::{TerrainChunk, TerrainLayer};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

#[derive(Default)]
struct Synthetic {
    files: BTreeMap<String, Vec<u8>>,
    bytes: AtomicUsize,
    calls: AtomicUsize,
    full_len: usize,
}
impl Reader for Synthetic {
    fn len(&self, name: &str) -> Result<u64, ReadError> {
        if name.ends_with(".rvetchunk") {
            return Ok(self.full_len as u64);
        }
        self.files
            .get(name)
            .map(|v| v.len() as u64)
            .ok_or_else(|| name.to_owned().into())
    }
    fn range(&self, name: &str, r: Range<u64>) -> Result<Vec<u8>, ReadError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.bytes
            .fetch_add((r.end - r.start) as usize, Ordering::Relaxed);
        Ok(self.files[name][r.start as usize..r.end as usize].to_vec())
    }
}
impl ChunkReader for Synthetic {
    fn read(&self, name: &str) -> Result<ChunkRead, ResourceError> {
        let mut it = name
            .rsplit('/')
            .next()
            .unwrap()
            .trim_end_matches(".rvetchunk")
            .split('_')
            .skip(1)
            .map(|v| v.parse().unwrap());
        let chunk =
            TerrainChunk::new(ChunkCoord::new(it.next().unwrap(), it.next().unwrap()), 0).unwrap();
        let bytes = chunk.encode().unwrap();
        self.bytes.fetch_add(bytes.len(), Ordering::Relaxed);
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(Box::pin(std::future::ready(Ok(bytes))))
    }
}
fn manifest() -> VirtualPath {
    VirtualPath::parse("terrain/island.rveterrain").unwrap()
}
fn make(coords: Vec<ChunkCoord>) -> (TerrainDesc, Synthetic) {
    let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "ground.png")]);
    desc.chunks = coords;
    let coverage = TerrainCoverage::new(&desc).unwrap();
    let mut data = Synthetic {
        full_len: TerrainChunk::new(desc.chunks[0], 0)
            .unwrap()
            .encode()
            .unwrap()
            .len(),
        ..Default::default()
    };
    for (r, _) in coverage.regions() {
        let bytes = coverage
            .build_region(r, |c| Ok((TerrainChunk::new(c, 0)?, data.full_len as u64)))
            .unwrap();
        data.files.insert(path(&manifest(), r), bytes);
    }
    (desc, data)
}
fn open(desc: &TerrainDesc, data: Arc<Synthetic>) -> Regional {
    Regional::open(
        data,
        &manifest(),
        desc,
        &[[1.; 3]],
        Default::default(),
        true,
        &|| false,
    )
    .unwrap_or_else(|_| panic!("opening synthetic coverage"))
}
fn format(desc: &TerrainDesc) -> Arc<TerrainChunkFormat> {
    let maps = terrain_layer_maps(&[TerrainLayerImages {
        albedo: TerrainImage {
            size: [1; 2],
            rgba: &[255; 4],
        },
        height: None,
        normal: None,
    }])
    .unwrap();
    let mut layers = Vec::new();
    let render = terrain_render_desc(desc, &maps, 66, &mut layers).unwrap();
    Arc::new(TerrainChunkFormat::for_hierarchy(&render))
}
#[test]
fn regional_index_cache_bounds_network_reads_and_separates_revisions() {
    let (desc, data) = make((0..17).map(|x| ChunkCoord::new(x * 16, 0)).collect());
    let data = Arc::new(data);
    let first = open(&desc, data.clone());
    assert_eq!(data.calls.load(Ordering::Relaxed), 17);
    assert_eq!(data.bytes.load(Ordering::Relaxed), 17 * (64 + 120));
    let second = open(&desc, data.clone());
    let mut cache = IndexCache::default();
    let get = |cache: &mut IndexCache, terrain: &Regional, coord| {
        cache
            .get(data.as_ref(), &manifest(), &terrain.hierarchy, coord)
            .unwrap()
    };
    for &coord in &desc.chunks {
        get(&mut cache, &first, coord);
    }
    assert_eq!(cache.entries.len(), 16);
    let calls = data.calls.load(Ordering::Relaxed);
    let coord = desc.chunks[16];
    let a = get(&mut cache, &first, coord);
    assert_eq!(data.calls.load(Ordering::Relaxed), calls);
    let b = get(&mut cache, &second, coord);
    assert!(!Arc::ptr_eq(&a, &b));
    assert_eq!(cache.entries.len(), 1);
    assert_eq!(data.calls.load(Ordering::Relaxed), calls + 1);
    assert!(first.full_indices.is_empty() && second.full_indices.is_empty());
}

#[test]
fn regional_hash_uses_global_chunk_order_and_failed_root_does_not_poison_other_roots() {
    let c = ChunkCoord::new;
    let (desc, mut data) = make(vec![c(0, 17), c(1, 0), c(0, 0), c(-32767, 0), c(32767, 0)]);
    *data
        .files
        .get_mut(&path(&manifest(), Region::of(c(0, 0))))
        .unwrap()
        .last_mut()
        .unwrap() ^= 1;
    let mut r = open(&desc, Arc::new(data));
    let mut coords = desc.chunks.clone();
    coords.sort();
    assert_eq!(
        r.nav,
        Some(engine_nav_scene::terrain_hash(
            desc.cell_size,
            desc.height_step,
            coords
                .into_iter()
                .map(|v| (v, TerrainChunk::new(v, 0).unwrap().heights_hash()))
        ))
    );
    let area = StreamArea::new(&desc, 480.);
    r.plan(&area, &[[0.; 2]], 1e10, &desc.chunks, false);
    let mut failures = 0;
    loop {
        match r.advance(&area) {
            Ok(false) => break,
            Err(_) => failures += 1,
            _ => {}
        }
    }
    assert_eq!(failures, 1);
    assert!(r.leaves.contains_key(&c(32767, 0)));
    assert!(r.leaves.contains_key(&c(-32767, 0)));
    assert!(!r.leaves.contains_key(&c(1, 0)));
    r.plan(&area, &[[0.; 2]], 1e10, &desc.chunks, false);
    assert!(!r.advance(&area).unwrap());
}

#[test]
#[ignore = "quantitative streaming fixture, generates 43,008 real RVTF entries"]
fn regional_streaming_measurements() {
    for stride in [1, 2] {
        for side in [32, 64, 128] {
            let coords = (0..side)
                .flat_map(|x| (0..side).map(move |z| ChunkCoord::new(x * stride, z * stride)))
                .collect();
            let (desc, data) = make(coords);
            let data = Arc::new(data);
            let fmt = format(&desc);
            let start = Instant::now();
            let r = open(&desc, data.clone());
            let area = StreamArea::new(&desc, 480.);
            let capacity = area.capacity().min(128);
            let source = Arc::new(TerrainSource {
                desc,
                path: manifest().as_str().into(),
                area,
                capacity,
                collides: true,
                files: Default::default(),
                hashes: Default::default(),
            });
            let mut state = TerrainState::new(source.clone());
            state.regional = Some(Box::new(r));
            state.far_distance = 1024.;
            let mut shapes = BTreeMap::new();
            for initial in [true, false] {
                let time = if initial { start } else { Instant::now() };
                let eye = if initial {
                    [128.; 2]
                } else {
                    [20. * 256. + 128.; 2]
                };
                let motion = [engine_physics::query::TerrainMotion {
                    bounds: WorldBounds {
                        min: glam::DVec3::new(eye[0], 0., eye[1]),
                        max: glam::DVec3::new(eye[0] + 1., 1., eye[1] + 1.),
                    },
                    velocity: Vec3::ZERO,
                    mask: 1,
                    dynamic: true,
                    held: false,
                }];
                state.initial = initial;
                let planning = Instant::now();
                let installed = shapes.keys().copied().collect();
                state.set_demand(
                    None,
                    &[([0.; 3], 0)],
                    Some(&motion),
                    &Default::default(),
                    &installed,
                );
                state.update(&[eye], &[[0.; 3]], Some(&[]));
                for c in state.surplus_bodies() {
                    shapes.remove(&c);
                }
                let installed = shapes.keys().copied().collect();
                state.reconcile(&installed, &installed);
                let mut max_time = planning.elapsed();
                let mut high = 0;
                let mut turns = 0;
                let mut max_reads = 0;
                let mut max_packet = 0;
                loop {
                    let tick = Instant::now();
                    let calls = data.calls.load(Ordering::Relaxed);
                    assert!(state.start_limited(data.as_ref(), 1).is_empty());
                    assert!(
                        state
                            .poll_reads(&mut Context::from_waker(Waker::noop()), |_| {})
                            .is_empty()
                    );
                    if let Some(decoded) = state.decode_next() {
                        decoded.unwrap()
                    }
                    if let Some(shape) = state.next_body() {
                        let shape = shape.unwrap();
                        shapes.insert(shape.coord(), shape);
                    }
                    let r = state.regional.as_mut().unwrap();
                    let busy = r.advance(&source.area).unwrap();
                    let pages = r.batch(&fmt, &state.chunks, &source.area).unwrap();
                    let packet: usize = pages.iter().map(PreparedTerrainPage::memory_bytes).sum();
                    max_packet = max_packet.max(pages.len());
                    r.installed
                        .retain(|k, _| r.desired.iter().any(|(v, _)| v == k));
                    r.installed
                        .extend(pages.iter().map(PreparedTerrainPage::demand));
                    let peak = packet
                        + state.chunks.len() * 791570
                        + shapes.len() * 257 * 257 * 4
                        + (r.pages.len() + r.leaves.len()) * 50700
                        + r.tiles
                            .values()
                            .map(|t| 42250 + usize::from(t.leaf().is_some()) * 50700)
                            .sum::<usize>()
                        + r.indices
                            .entries
                            .iter()
                            .map(|(_, i)| i.entries().len() * 128)
                            .sum::<usize>();
                    high = high.max(peak);
                    max_reads = max_reads.max(data.calls.load(Ordering::Relaxed) - calls);
                    max_time = max_time.max(tick.elapsed());
                    turns += 1;
                    if !busy && state.is_loaded() && pages.is_empty() {
                        break;
                    }
                    assert!(turns < 10000);
                }
                assert!(state.plan.bodies.iter().all(|c| shapes.contains_key(c)));
                let r = state.regional.as_ref().unwrap();
                let live_gpu = r.installed.len() * 65 * 65 * 18
                    + r.installed.values().filter(|v| **v).count()
                        * (257 * 257 * 12 + 256 * 256 * 2);
                let meta = source.desc.chunks.len()
                    * (24 + 2 * std::mem::size_of::<super::super::plan::Node>())
                    + data.files.len() * 40;
                eprintln!(
                    "REGIONAL {stride} {} {initial} bytes={} reads={} heap={high} meta={meta} gpu={live_gpu} ms={:.2} turns={turns} max_reads={max_reads} max_packet={max_packet} max_us={}",
                    side * side,
                    data.bytes.swap(0, Ordering::Relaxed),
                    data.calls.swap(0, Ordering::Relaxed),
                    time.elapsed().as_secs_f64() * 1000.,
                    max_time.as_micros()
                );
                assert!(max_packet <= 24 && max_reads <= 8 && high < 128 << 20);
            }
        }
    }
}

#[test]
fn regional_range_is_available_without_a_full_slot_and_corruption_does_not_loop() {
    let c = ChunkCoord::new(2, -3);
    let (desc, mut data) = make(vec![c]);
    let urgent = BTreeSet::from([c]);
    let mut clean = open(
        &desc,
        Arc::new(Synthetic {
            files: data.files.clone(),
            ..Default::default()
        }),
    );
    assert!(clean.refine_range(&urgent).unwrap());
    assert_eq!(clean.ranges[&c], [0., 0.]);
    assert!(clean.leaves.is_empty());
    *data.files.values_mut().next().unwrap().last_mut().unwrap() ^= 1;
    let data = Arc::new(data);
    let mut broken = open(&desc, data.clone());
    assert!(broken.refine_range(&urgent).is_err());
    let calls = data.calls.load(Ordering::Relaxed);
    assert!(!broken.refine_range(&urgent).unwrap());
    assert_eq!(calls, data.calls.load(Ordering::Relaxed));
    assert!(!broken.ranges.contains_key(&c));
    broken.check_full(c).unwrap();
    broken
        .hierarchy
        .validate_full(&broken.full_indices[&c], &TerrainChunk::new(c, 0).unwrap())
        .unwrap();
}

#[test]
fn regional_full_rejects_a_same_length_different_source_and_hides_approximation() {
    let c = ChunkCoord::new(0, 0);
    let (desc, mut data) = make(vec![c]);
    // Keep the wire length identical by changing only the uncompressed height base.
    let mut bytes = TerrainChunk::new(c, 0).unwrap().encode().unwrap();
    assert_eq!(bytes.len(), data.full_len);
    bytes[14] ^= 1;
    let other = TerrainChunk::decode(&bytes, c).unwrap();
    assert_ne!(
        other.content_hash(),
        TerrainChunk::new(c, 0).unwrap().content_hash()
    );
    data.full_len = bytes.len();
    let mut r = open(&desc, Arc::new(data));
    let area = StreamArea::new(&desc, 1.);
    r.plan(&area, &[[0.; 2]], 1024., &[c], true);
    while r.advance(&area).unwrap() {}
    r.check_full(c).unwrap();
    let source = Arc::new(TerrainSource {
        desc,
        path: manifest().as_str().into(),
        area,
        capacity: 1,
        collides: false,
        files: Default::default(),
        hashes: Default::default(),
    });
    let mut state = TerrainState::new(source);
    state.regional = Some(Box::new(r));
    state.update(&[[0.; 2]], &[], Some(&[]));
    assert!(
        state
            .snapshot(None)
            .sample_exact([0.; 3], 1., 1., true)
            .unwrap()
            .approximate
    );
    struct Other(Vec<u8>);
    impl ChunkReader for Other {
        fn read(&self, _: &str) -> Result<ChunkRead, ResourceError> {
            Ok(Box::pin(std::future::ready(Ok(self.0.clone()))))
        }
    }
    assert!(state.start_reads(&Other(bytes)).is_empty());
    assert!(
        state
            .poll_reads(&mut Context::from_waker(Waker::noop()), |_| {})
            .is_empty()
    );
    assert!(state.decode_next().unwrap().unwrap_err().stale);
    assert_eq!(
        state.snapshot(None).sample_exact([0.; 3], 1., 1., true),
        Err(engine_script::TerrainMiss::NotLoaded)
    );
}

#[test]
fn regional_queue_pressure_retries_the_current_node_without_poisoning_the_branch() {
    struct Busy(Arc<Synthetic>, std::sync::atomic::AtomicBool);
    impl Reader for Busy {
        fn len(&self, path: &str) -> Result<u64, ReadError> {
            self.0.len(path)
        }
        fn range(&self, path: &str, r: Range<u64>) -> Result<Vec<u8>, ReadError> {
            if self.1.swap(false, Ordering::Relaxed) {
                return Err(ReadError::Busy);
            }
            self.0.range(path, r)
        }
    }
    let c = ChunkCoord::new(0, 0);
    let (desc, data) = make(vec![c]);
    let data = Arc::new(data);
    let mut r = open(&desc, data.clone());
    let area = StreamArea::new(&desc, 480.);
    r.reader = Arc::new(Busy(data, true.into()));
    r.plan(&area, &[[0.; 2]], 1024., &[c], true);
    while r.advance(&area).unwrap() {}
    assert!(r.leaves.contains_key(&c));
    assert!(r.failed.is_empty());
}
