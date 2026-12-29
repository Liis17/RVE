//! Internal scale fixture, independent of the public project limit. All RVTC
//! inputs, RVTF regions and archive indexes are real. Navigation projects the
//! full grid, then cancels after a bounded window; no world-size sidecar.
//! Run the filtered test alone so the allocator counts only this fixture.

use super::{TempDir, USED, peak};
use engine_files::{FileSource, ReadAt, VirtualPath};
use engine_nav::BakeError;
use engine_nav_scene::{
    NavInputs, NavSceneError, TerrainReadError, TerrainSource, bake_streamed,
    input_hash_with_digests, terrain_hash,
};
use engine_pak::{Archive, ArchiveWriter, BlobOptions, Codec, WriterOptions};
use engine_scene::{SceneDocument, World};
use engine_terrain::{ChunkCoord, TerrainChunk, TerrainCoverage, TerrainDesc, TerrainLayer};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const MANIFEST: &str = "ground.rveterrain";
const SCENE: &str = "[navigation]\ncell_size=1.0\n[[assets]]\npath='/ground.rveterrain'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\n";

#[derive(Default)]
struct Counts {
    calls: AtomicUsize,
    bytes: AtomicUsize,
}

struct Recording(FileSource, Arc<Counts>);
impl ReadAt for Recording {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read_at(offset, buffer)?;
        self.1.calls.fetch_add(1, Relaxed);
        self.1.bytes.fetch_add(n, Relaxed);
        Ok(n)
    }
}

impl Counts {
    fn take(&self) -> (usize, usize) {
        (self.calls.swap(0, Relaxed), self.bytes.swap(0, Relaxed))
    }
}

struct Revision {
    len: u64,
    bytes: blake3::Hash,
    heights: [u8; 32],
}

struct Heights<'a> {
    archive: &'a Archive,
    desc: &'a TerrainDesc,
    revisions: &'a BTreeMap<ChunkCoord, Revision>,
    start: Instant,
    first: OnceLock<(Duration, usize)>,
}

fn chunk_path(coord: ChunkCoord) -> VirtualPath {
    TerrainDesc::chunk_path(&VirtualPath::parse(MANIFEST).unwrap(), coord).unwrap()
}

impl TerrainSource for Heights<'_> {
    fn description(&self, path: &str) -> Option<&TerrainDesc> {
        (path == MANIFEST).then_some(self.desc)
    }
    fn read(&self, path: &str, coord: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
        assert_eq!(path, MANIFEST);
        self.first
            .get_or_init(|| (self.start.elapsed(), USED.load(Relaxed)));
        let data = self.archive.read_all(&chunk_path(coord)).unwrap();
        let revision = &self.revisions[&coord];
        assert_eq!(revision.len, data.len() as u64);
        assert_eq!(revision.bytes, blake3::hash(&data));
        Ok(TerrainChunk::decode(&data, coord).unwrap())
    }
}

// Discard tile data as it is written. Cancellation still joins all workers.
struct Window<'a>(&'a AtomicUsize);
impl Seek for Window<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        assert_eq!(from, SeekFrom::Current(0));
        Ok(self.0.load(Relaxed) as u64)
    }
}
impl Write for Window<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.fetch_add(buf.len(), Relaxed);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn sample(side: i32, stride: i32) {
    let temp = TempDir::new();
    let file = temp.0.join("terrain.rvepak");
    let count = (side * side) as usize;
    let start = Instant::now();
    let initial = USED.load(Relaxed);
    let mut d = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
    d.cell_size = 1.;
    d.chunks = (0..side * side)
        .map(|i| {
            ChunkCoord::new(
                (i % side - side / 2) * stride,
                (i / side - side / 2) * stride,
            )
        })
        .collect();
    let coverage = TerrainCoverage::owned(d).unwrap();
    let desc = coverage.description();
    let metadata = USED.load(Relaxed) - initial;
    let covered = start.elapsed();
    let path = VirtualPath::parse(MANIFEST).unwrap();
    let options = WriterOptions {
        codec: Codec::None,
        ..Default::default()
    };
    let far = BlobOptions {
        chunk_size: 32 * 1024,
        ..BlobOptions::from(&options)
    };
    let mut writer =
        ArchiveWriter::with_spool_dir(File::create(&file).unwrap(), options, &temp.0).unwrap();
    writer
        .add_local(path.clone(), desc.to_toml().unwrap().as_bytes(), None)
        .unwrap();

    // Coordinate-only header changes keep a large flat control small on disk.
    let template = TerrainChunk::new(ChunkCoord::new(0, 0), 0)
        .unwrap()
        .encode()
        .unwrap();
    let encoded = |c: ChunkCoord| {
        let mut data = template.clone();
        data[6..10].copy_from_slice(&c.x.to_le_bytes());
        data[10..14].copy_from_slice(&c.z.to_le_bytes());
        data
    };
    let mut revisions = BTreeMap::new();
    let mut revision_bytes = 0;
    let mut work = 0;
    let mut reads = 0;
    let mut regions = 0;
    let mut largest_window = 0;
    let mut preparation = Duration::ZERO;
    let mut packing = Duration::ZERO;
    for (region, _) in coverage.regions() {
        let before = USED.load(Relaxed);
        let start = Instant::now();
        let mut window = 0;
        let (bytes, working) = peak(|| {
            coverage
                .build_region(region, |coord| {
                    window += 1;
                    let bytes = encoded(coord);
                    let chunk = TerrainChunk::decode(&bytes, coord)?;
                    let len = bytes.len() as u64;
                    let hash = blake3::hash(&bytes);
                    let prior = revisions.entry(coord).or_insert_with(|| Revision {
                        len,
                        bytes: hash,
                        heights: chunk.heights_hash(),
                    });
                    assert_eq!((prior.len, prior.bytes), (len, hash));
                    Ok((chunk, len))
                })
                .unwrap()
        });
        preparation += start.elapsed();
        // Include the output and this region's new map entries in the peak.
        work = work.max(working);
        reads += window;
        largest_window = largest_window.max(window);
        regions += 1;
        revision_bytes += USED.load(Relaxed).saturating_sub(before + bytes.capacity());
        let start = Instant::now();
        writer
            .add_local_with_options(
                TerrainDesc::far_region_path(&path, region).unwrap(),
                bytes.as_slice(),
                far,
                None,
            )
            .unwrap();
        packing += start.elapsed();
    }
    assert_eq!(revisions.len(), count);
    assert!(largest_window <= 18 * 18);
    assert!(work < 48 * 1024 * 1024);
    let start = Instant::now();
    let digest = terrain_hash(
        desc.cell_size,
        desc.height_step,
        revisions.iter().map(|(&c, r)| (c, r.heights)),
    );
    let hash_time = start.elapsed();
    let start = Instant::now();
    for (&coord, rev) in &revisions {
        let data = encoded(coord);
        assert_eq!(blake3::hash(&data), rev.bytes);
        writer
            .add_local(chunk_path(coord), data.as_slice(), None)
            .unwrap();
    }
    drop(writer.finish().unwrap());
    packing += start.elapsed();
    let counts = Arc::new(Counts::default());
    let archive =
        Archive::open(Recording(FileSource::open(&file).unwrap(), counts.clone())).unwrap();
    counts.take();
    let start = Instant::now();
    let mut prefixes = 0;
    let mut indexed = 0;
    for (region, _) in coverage.regions() {
        let path = TerrainDesc::far_region_path(&path, region).unwrap();
        let len = archive.stat(&path).unwrap().size;
        let bytes = archive
            .read_range(&path, coverage.region_prefix_range(region, len).unwrap())
            .unwrap();
        prefixes += bytes.len();
        let index = coverage.decode_region_prefix(region, len, &bytes).unwrap();
        for entry in index.entries() {
            assert_eq!(entry.heights_hash, revisions[&entry.coord].heights);
            indexed += 1;
        }
    }
    let index_time = start.elapsed();
    let prefix_io = counts.take();
    assert_eq!(indexed, count);
    assert_eq!(prefix_io.0, regions);
    eprintln!(
        "n={count} stride={stride} coverage={covered:?} coverage_B={metadata} revisions_B={revision_bytes} regions={regions} prepare={preparation:?} sources={reads}/{} max_window={largest_window} peak_region_B={work} hash={hash_time:?} pack={packing:?} archive_B={} index_B={} prefixes={index_time:?} logical={regions}/{prefixes} ReadAt={prefix_io:?}",
        reads * template.len(),
        file.metadata().unwrap().len(),
        archive.index_len()
    );

    let world =
        World::from_document(&SceneDocument::parse("sample.rvescene", SCENE).unwrap()).unwrap();
    let hash = input_hash_with_digests(
        NavInputs {
            world: &world,
            models: &[],
            terrain: &|_| None,
        },
        &|p| (p == MANIFEST).then_some(digest),
    )
    .unwrap();
    let source = Heights {
        archive: &archive,
        desc,
        revisions: &revisions,
        start: Instant::now(),
        first: OnceLock::new(),
    };
    let written = AtomicUsize::new(0);
    let baseline = USED.load(Relaxed);
    let (result, nav_peak) = peak(|| {
        bake_streamed(&world, &[], &source, hash, &mut Window(&written), &|| {
            written.load(Relaxed) >= 2 * 1024 * 1024
        })
    });
    let nav_time = source.start.elapsed();
    assert!(
        matches!(result, Err(NavSceneError::Bake(BakeError::Cancelled))),
        "{result:?}"
    );
    let (projected, live) = source.first.get().unwrap();
    let initial = live.saturating_sub(baseline);
    let nav_io = counts.take();
    assert!(nav_io.0 > 0 && nav_io.0 < count);
    eprintln!(
        "n={count} stride={stride} first_height={projected:?} live_before_first_B={initial} nav_window={nav_time:?} nav_output_B={} nav_peak_B={nav_peak} above_first_B={} nav_ReadAt={nav_io:?}",
        written.load(Relaxed),
        nav_peak.saturating_sub(initial)
    );
}

#[test]
#[ignore = "full regional archives and sampled navigation windows through 16384 chunks"]
fn dense_and_sparse_windows() {
    for side in [32, 64, 128] {
        for stride in [1, 17] {
            sample(side, stride);
        }
    }
}
