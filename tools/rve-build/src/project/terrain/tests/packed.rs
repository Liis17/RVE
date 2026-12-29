//! Measure the archive boundary, independently of the operating system page cache.
use super::*;
use engine_files::{FileSource, ReadAt};
use engine_nav::{
    NavHeader, NavMap, NavMapOptions, NavQueryError, NavRead, NavReadError, NavReader, PathStatus,
};
use engine_pak::{ArchiveCatalog, BuildFileInput, Codec, PakError, ProgrammaticArchive};
use engine_terrain::{CHUNK_VERTICES, FarRegionCoord};
use std::io;
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const NAV: &str = "scenes/main.rvenav";
const BLOCK: u64 = 32 * 1024;

#[derive(Clone, Default)]
struct Reads(Arc<Mutex<Vec<Range<u64>>>>);

impl Reads {
    fn push(&self, range: Range<u64>) {
        self.0.lock().unwrap().push(range);
    }
    fn take(&self) -> Vec<Range<u64>> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

struct Recording(FileSource, Reads);

impl ReadAt for Recording {
    fn len(&self) -> io::Result<u64> {
        self.0.len()
    }
    fn read_at(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read_at(offset, buffer)?;
        self.1.push(offset..offset + n as u64);
        Ok(n)
    }
}

struct Meter {
    archive: Archive,
    logical: Reads,
    physical: Reads,
}

fn bytes(ranges: &[Range<u64>]) -> u64 {
    ranges.iter().map(|r| r.end - r.start).sum()
}

impl Meter {
    fn open(file: &Path) -> Self {
        let physical = Reads::default();
        let archive =
            Archive::open(Recording(FileSource::open(file).unwrap(), physical.clone())).unwrap();
        physical.take(); // exclude open, including the RVEPAK index
        eprintln!(
            "{} archive={} index={}",
            file.file_name().unwrap().to_string_lossy(),
            fs::metadata(file).unwrap().len(),
            archive.index_len()
        );
        Self {
            archive,
            logical: Reads::default(),
            physical,
        }
    }
    fn read(&self, path: &VirtualPath, range: Range<u64>) -> engine_pak::Result<Vec<u8>> {
        self.logical.push(range.clone());
        self.archive.read_range(path, range)
    }
    fn report(&self, label: &str) -> (Vec<Range<u64>>, Vec<Range<u64>>) {
        let logical = self.logical.take();
        let physical = self.physical.take();
        eprintln!(
            "{label}: logical={} calls={} ReadAt={} calls={}",
            bytes(&logical),
            logical.len(),
            bytes(&physical),
            physical.len()
        );
        (logical, physical)
    }
}

/// Keep all seams flat. A deterministic irregular height at L0 vertices makes
/// the regional frames span real archive blocks without large source files.
fn template(rough: bool) -> Vec<u8> {
    let mut chunk = TerrainChunk::new(ChunkCoord::new(0, 0), 0).unwrap();
    if rough {
        let mut heights = vec![0; CHUNK_VERTICES * CHUNK_VERTICES];
        let mut state = 27u32;
        for z in (4..256).step_by(4) {
            for x in (4..256).step_by(4) {
                state = state.wrapping_mul(1664525).wrapping_add(1013904223);
                heights[z * CHUNK_VERTICES + x] = i64::from(state >> 18);
            }
        }
        chunk.replace_heights_q(&heights).unwrap();
    }
    chunk.encode().unwrap()
}

fn populate(root: &Path, d: &TerrainDesc, rough: bool) -> usize {
    put(root, MANIFEST, d.to_toml().unwrap());
    let mut data = template(rough);
    for &coord in &d.chunks {
        // Coordinates belong to the RVTC header, outside the shared zstd payload.
        data[6..10].copy_from_slice(&coord.x.to_le_bytes());
        data[10..14].copy_from_slice(&coord.z.to_le_bytes());
        put(
            root,
            chunk_path(&vp(MANIFEST), coord).unwrap().as_str(),
            &data,
        );
    }
    data.len()
}

fn baseline(root: &Path, build: &ProjectBuild) -> PathBuf {
    let out = root.join("baseline");
    let inputs = build
        .files
        .iter()
        .filter(|(path, _)| build.assignments[*path] == "scene-main")
        .map(|(path, source)| {
            let mut input = BuildFileInput::new(source, path.clone());
            if extension_is(path.as_str(), "rvetfar") || extension_is(path.as_str(), "rvetchunk") {
                input.codec = Some(Codec::None);
            }
            input
        })
        .collect();
    engine_pak::build_archive_set(
        vec![ProgrammaticArchive {
            name: "baseline".into(),
            inputs,
        }],
        &out,
        BuildCompression::default(),
        Default::default(),
    )
    .unwrap();
    out.join("baseline.rvepak")
}

#[test]
fn regional_prefix_pages_boundaries_and_checksums_use_actual_archive_blocks() {
    for count in [1, 256] {
        let dir = project();
        let root = dir.path();
        let mut d = desc(0);
        d.chunks = (0..count)
            .map(|i| ChunkCoord::new(i % 16, i / 16))
            .collect();
        populate(root, &d, count > 1);
        let build = prepare_project_for_build(root).unwrap();
        let out = root.join("game");
        build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
        let coverage = TerrainCoverage::new(&d).unwrap();
        let home = FarRegionCoord::of(d.chunks[0]);
        let path = vp(REGION);
        let data = fs::read(&build.files[&path]).unwrap();
        let len = data.len() as u64;
        let prefix = coverage.region_prefix_range(home, len).unwrap();
        assert_eq!(prefix, 0..64 + count as u64 * 120);
        if count > 1 {
            assert!(len > 256 * 1024 && !len.is_multiple_of(BLOCK));
        } else {
            assert!(len < BLOCK);
        }
        eprintln!("region chunks={count} bytes={len}");
        for (file, block) in [
            (out.join("scene-main.rvepak"), BLOCK),
            (baseline(root, &build), 256 * 1024),
        ] {
            let meter = Meter::open(&file);
            assert_eq!(meter.archive.stat(&path).unwrap().codec, Codec::None);
            let header = meter.read(&path, prefix.clone()).unwrap();
            let (logical, physical) = meter.report("prefix");
            assert_eq!(logical, std::slice::from_ref(&prefix));
            // The uncompressed reader verifies an entire block in 64 KiB pieces.
            let reads = |size: u64| size.div_ceil(block.min(64 * 1024)) as usize;
            assert_eq!(physical.len(), reads(len.min(block)));
            assert_eq!(bytes(&physical), len.min(block));
            let index = coverage.decode_region_prefix(home, len, &header).unwrap();
            let entries = &index.entries()[..8.min(index.entries().len())];
            let range = entries[0].range.start..entries.last().unwrap().range.end;
            let frames = meter.read(&path, range.clone()).unwrap();
            let (pages, blocks) = meter.report("page group");
            assert_eq!(pages, std::slice::from_ref(&range));
            let n = range.end.div_ceil(block);
            assert_eq!(bytes(&blocks), (n * block).min(len));
            assert_eq!(blocks.len(), reads(bytes(&blocks)));
            for entry in entries {
                let start = (entry.range.start - range.start) as usize;
                let end = (entry.range.end - range.start) as usize;
                assert_eq!(
                    index
                        .decode_chunk(entry.coord, &frames[start..end])
                        .unwrap()
                        .coord(),
                    entry.coord
                );
            }
            if count > 1 {
                let boundary = BLOCK - 8..BLOCK + 12;
                assert_eq!(
                    meter.read(&path, boundary.clone()).unwrap(),
                    data[boundary.start as usize..boundary.end as usize]
                );
                let (_, blocks) = meter.report("cross 32 KiB");
                assert_eq!(blocks.len(), reads(bytes(&blocks)));
                assert_eq!(
                    bytes(&blocks),
                    if block == BLOCK { 2 * BLOCK } else { block }
                );
                let last = meter.read(&path, len - 1..len).unwrap();
                assert_eq!(last, data[data.len() - 1..]);
                let (_, blocks) = meter.report("tail");
                assert_eq!(blocks.len(), reads(bytes(&blocks)));
                assert_eq!(bytes(&blocks), len % block);
            }
            // Flip a byte after the requested range in the same physical block.
            let at = physical[0].start + prefix.end;
            assert!(at < physical[0].end);
            drop(meter);
            let mut damaged = fs::read(&file).unwrap();
            damaged[at as usize] ^= 1;
            fs::write(&file, damaged).unwrap();
            let corrupt = Meter::open(&file);
            assert!(matches!(
                corrupt.read(&path, prefix.clone()),
                Err(PakError::Corrupt(_))
            ));
        }
    }
}

#[test]
fn explicit_chunk_without_a_manifest_keeps_uncompressed_storage_in_either_order() {
    for (plain, chunk) in [("a.bin", "z.rvetchunk"), ("z.bin", "a.rvetchunk")] {
        let dir = project();
        let root = dir.path();
        let data = template(false);
        put(root, plain, &data);
        put(root, chunk, &data);
        put(
            root,
            MAIN,
            format!("[[assets]]\npath='/{plain}'\n[[assets]]\npath='/{chunk}'\n{CAMERA}"),
        );
        let build = prepare_project_for_build(root).unwrap();
        assert!(!build.files.contains_key(&vp(MANIFEST)));
        let out = root.join("game");
        build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
        let archive = Archive::open_file(out.join("scene-main.rvepak")).unwrap();
        let stored = archive.stat(&vp(chunk)).unwrap();
        assert_eq!(stored.blob_id, archive.stat(&vp(plain)).unwrap().blob_id);
        assert_eq!(stored.codec, Codec::None, "{plain} / {chunk}");
        assert_eq!(archive.read_all(&vp(chunk)).unwrap(), data);
    }
}

#[test]
fn ordinary_owners_cannot_override_terrain_storage_in_either_archive_order() {
    let dir = project();
    let root = dir.path();
    let d = desc(12);
    populate(root, &d, true);
    let seed = prepare_project(root).unwrap();
    for (name, target) in [("far.bin", REGION), ("chunk.bin", CHUNK)] {
        put(root, name, fs::read(&seed.files[&vp(target)]).unwrap());
    }
    drop(seed);
    for name in ["aaa", "zzz"] {
        put(
            root,
            MAIN,
            format!(
                "{}[[assets]]\npath='/far.bin'\narchive='{name}'\n[[assets]]\npath='/chunk.bin'\narchive='{name}'\n",
                scene(1)
            ),
        );
        let build = prepare_project_for_build(root).unwrap();
        let out = root.join(name);
        build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
        let catalog =
            ArchiveCatalog::open_directory(&out, Default::default(), Default::default()).unwrap();
        let owner = if name == "aaa" { name } else { "scene-main" };
        let owner_id = Archive::open_file(out.join(format!("{owner}.rvepak")))
            .unwrap()
            .archive_id();
        for (alias, target) in [("far.bin", REGION), ("chunk.bin", CHUNK)] {
            let stat = catalog.stat(&vp(target)).unwrap();
            let ordinary = catalog.stat(&vp(alias)).unwrap();
            assert_eq!(stat.codec, Codec::None);
            assert_eq!(stat.blob_id, ordinary.blob_id);
            assert_eq!(stat.owner_archive_id, owner_id);
            assert_eq!(ordinary.owner_archive_id, owner_id);
            if target == REGION {
                assert!(stat.size > BLOCK);
                assert_eq!(u64::from(stat.chunk_count), stat.size.div_ceil(BLOCK));
            }
        }
    }
}

struct Route(Arc<Meter>);

impl NavReader for Route {
    fn read(&self, range: Range<u64>) -> NavRead {
        let meter = self.0.clone();
        Box::pin(async move {
            meter
                .read(&vp(NAV), range)
                .map_err(|error| NavReadError::Failed(error.to_string()))
        })
    }
}

fn route_project() -> TempDir {
    let dir = project();
    let root = dir.path();
    let mut d = desc(4);
    d.cell_size = 1.;
    populate(root, &d, false);
    put(
        root,
        MAIN,
        format!("[navigation]\ncell_size=1.0\n{}", scene(1)),
    );
    dir
}

#[test]
#[ignore = "measure preparation and packing with empty and populated project caches"]
fn repeated_navigation_build_with_project_caches() {
    let dir = route_project();
    let root = dir.path();
    let sidecar = root.join("Assets").join(NAV);
    assert!(!root.join(".rve").exists() && !sidecar.exists());
    let run = |label: &str| {
        let start = Instant::now();
        let build = prepare_project_for_build(root).unwrap();
        let prepared = start.elapsed();

        let out = root.join(label);
        let mut cache = crate::archives::open_pak_cache(&build.project_dir).unwrap();
        let start = Instant::now();
        build_project_archives(&build, &out, BuildCompression::default(), Some(&mut cache))
            .unwrap();
        let packed = start.elapsed();

        let stats = cache.stats();
        let source = fs::canonicalize(&build.files[&vp(NAV)]).unwrap();
        let archive = Archive::open_file(out.join("scene-main.rvepak")).unwrap();
        let bytes = archive.read_all(&vp(NAV)).unwrap();
        assert!(bytes == fs::read(&source).unwrap());
        eprintln!(
            "{label}: prepare={prepared:?} pack={packed:?} nav_bytes={} {stats:?}",
            bytes.len()
        );
        (source, bytes, stats)
    };
    let (cached, baked, cold) = run("cold");
    let nav_cache = crate::navigation::navigation_cache_dir(root);
    assert!(cached.starts_with(fs::canonicalize(nav_cache).unwrap()));
    assert!(cold.misses > 0);
    assert_eq!(cold.write_failures, 0);

    // A fresh bake could have identical bytes. Mark the cache entry to detect replacement.
    let marker = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::options()
        .write(true)
        .open(&cached)
        .unwrap()
        .set_modified(marker)
        .unwrap();
    let (reused, bytes, warm) = run("warm");
    assert_eq!(reused, cached);
    assert_eq!(fs::metadata(&cached).unwrap().modified().unwrap(), marker);
    assert!(bytes == baked);
    assert_eq!(warm.misses, 0);
    assert_eq!(warm.hits, cold.hits + cold.misses);

    put(root, NAV, &baked);
    let (selected, bytes, stats) = run("sidecar");
    assert_eq!(selected, fs::canonicalize(sidecar).unwrap());
    assert!(bytes == baked);
    assert_eq!(stats, warm);
}

#[test]
fn compressed_navigation_route_reads_ranges_from_a_real_release_archive() {
    let dir = route_project();
    let root = dir.path();
    let build = prepare_project_for_build(root).unwrap();
    let out = root.join("game");
    build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
    let mut observations = Vec::new();
    for file in [out.join("scene-main.rvepak"), baseline(root, &build)] {
        let meter = Arc::new(Meter::open(&file));
        let stat = meter.archive.stat(&vp(NAV)).unwrap();
        assert_eq!(stat.codec, Codec::Zstd);
        assert!(stat.size > 256 * 1024);
        let reader = Arc::new(Route(meter.clone()));
        let header = NavHeader::read(reader.as_ref()).unwrap();
        let map = NavMap::open(
            reader,
            header,
            NavMapOptions {
                preload: false,
                ..Default::default()
            },
        )
        .unwrap();
        let (index, index_blocks) = meter.report("nav header + index");
        assert_eq!(index, [0..NavHeader::SIZE as u64, header.index_range()]);
        let start = Instant::now();
        let route = loop {
            match map.find_path([12., 0., 128.].into(), [1012., 0., 128.].into()) {
                Ok(path) => break path,
                Err(NavQueryError::Unavailable) if start.elapsed() < Duration::from_secs(30) => {
                    std::thread::yield_now()
                }
                other => panic!("route: {other:?}"),
            }
        };
        assert_eq!(route.status, PathStatus::Found);
        drop(map);
        let (ranges, blocks) = meter.report("nav route");
        assert!(!ranges.is_empty() && !blocks.is_empty());
        assert!(bytes(&ranges) + bytes(&index) < stat.size);
        observations.push((
            bytes(&index_blocks),
            bytes(&ranges),
            ranges.len(),
            bytes(&blocks),
            blocks.len(),
        ));
    }
    assert_eq!(observations[0], observations[1]);
}

#[test]
#[ignore = "packs two complete 1024-chunk project fixtures"]
fn maximum_public_manifest_build_and_read_all_indexes() {
    for stride in [1, 17] {
        let dir = project();
        let root = dir.path();
        let mut d = desc(1024);
        for c in &mut d.chunks {
            c.x *= stride;
            c.z *= stride;
        }
        let source_bytes = populate(root, &d, true) * d.chunks.len();
        let start = Instant::now();
        let build = prepare_project_for_build(root).unwrap();
        let prepared = start.elapsed();
        let out = root.join("game");
        let start = Instant::now();
        build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
        let packed = start.elapsed();
        let coverage = TerrainCoverage::new(&d).unwrap();
        let meter = Meter::open(&out.join("scene-main.rvepak"));
        let start = Instant::now();
        let mut chunks = 0;
        for (region, _) in coverage.regions() {
            let path = TerrainDesc::far_region_path(&vp(MANIFEST), region).unwrap();
            let len = meter.archive.stat(&path).unwrap().size;
            let prefix = meter
                .read(&path, coverage.region_prefix_range(region, len).unwrap())
                .unwrap();
            chunks += coverage
                .decode_region_prefix(region, len, &prefix)
                .unwrap()
                .entries()
                .len();
        }
        let indexes = start.elapsed();
        let (logical, physical) = meter.report("all prefixes");
        assert_eq!(logical.len(), build.snapshot.regions.len());
        assert_eq!(logical.len(), physical.len());
        assert_eq!(chunks, 1024);
        let region = vp(REGION);
        let len = meter.archive.stat(&region).unwrap().size;
        let page = meter.read(&region, 0..len).unwrap();
        assert_eq!(page, fs::read(&build.files[&region]).unwrap());
        assert_eq!(meter.archive.read_all(&vp(CHUNK)).unwrap(), template(true));
        let total = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum::<u64>();
        eprintln!(
            "public n={chunks} stride={stride} source_bytes={source_bytes} prepare={prepared:?} pack={packed:?} all_indexes={indexes:?} all_archives={total}"
        );
    }
}
