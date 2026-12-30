use super::*;
use crate::archives::{build_project_archives, tests::create_terrain_project};
use crate::project::{
    ProjectBuild, prepare_project, prepare_project_for_build, prepare_project_for_check,
    prepare_project_for_server_build, prepare_project_traced, prepare_project_with_server,
};
use engine_pak::{Archive, BuildCompression};
use engine_scene::SceneDocument;
use engine_terrain::{TerrainFar, TerrainFoliageType, TerrainLayer};
use std::path::Path;

const MANIFEST: &str = "terrain/island.rveterrain";
const CHUNK: &str = "terrain/island.chunks/c_0_0.rvetchunk";
const REGION: &str = "terrain/island.chunks/far/r_0_0.rvetfar";
const LEGACY: &str = "terrain/island.chunks/far.rvetfar";
const MAIN: &str = "scenes/main.rvescene";
const CAMERA: &str = "[[objects]]\nid='camera'\n[objects.camera]\n";
const DECLARE: &str = "[[assets]]\npath='/terrain/island.rveterrain'\n";

fn vp(name: &str) -> VirtualPath {
    VirtualPath::parse(name).unwrap()
}
fn project() -> TempDir {
    let dir = TempDir::create(&std::env::temp_dir(), "rve-terrain-plan").unwrap();
    create_terrain_project(dir.path());
    dir
}

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join("Assets").join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
}
fn desc(n: i32) -> TerrainDesc {
    let mut d = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/textures/ground.png")]);
    d.chunks = (0..n).map(|i| ChunkCoord::new(i % 32, i / 32)).collect();
    d
}
fn instance(id: usize, manifest: &str, active: bool, collides: bool) -> String {
    format!(
        "[[objects]]\nid='land{id}'\nstatic=true\nactive={active}\n[objects.terrain]\nterrain='/{manifest}'\ncollides={collides}\n"
    )
}
fn scene(n: usize) -> String {
    let mut source = format!("{DECLARE}{CAMERA}");
    for id in 0..n {
        source += &instance(id, MANIFEST, id == 0, true);
    }
    source
}

fn assert_format(build: &ProjectBuild, expected: Option<&str>) {
    let paths: Vec<_> = build
        .assignments
        .keys()
        .filter(|p| extension_is(p.as_str(), "rvetfar"))
        .map(|p| p.as_str())
        .collect();
    assert_eq!(paths, expected.into_iter().collect::<Vec<_>>());
}

#[test]
fn direct_archives_read_only_graph_and_server_only_have_their_own_staging_contracts() {
    let dir = project();
    let root = dir.path();
    let (check, _) = prepare_project_traced(root).unwrap();
    assert_format(&check, Some(REGION));
    assert!(!check.files.contains_key(&vp(REGION)));
    assert!(!root.join(".rve").exists());
    assert!(check._terrain_far_temp.is_none());
    let direct = prepare_project(root).unwrap();
    assert_format(&direct, Some(REGION));
    let temp = direct.files[&vp(REGION)].parent().unwrap().to_path_buf();
    assert_eq!(
        fs::canonicalize(temp.parent().unwrap()).unwrap(),
        fs::canonicalize(root).unwrap()
    );
    let out = root.join("out");
    build_project_archives(&direct, &out, BuildCompression::default(), None).unwrap();
    let archive = Archive::open_file(out.join("scene-main.rvepak")).unwrap();
    assert_eq!(
        archive.read_all(&vp(REGION)).unwrap(),
        fs::read(&direct.files[&vp(REGION)]).unwrap()
    );
    drop(direct);
    assert!(!temp.exists());
    let build = prepare_project_for_build(root).unwrap();
    assert_eq!(build.assignments, check.assignments);
    assert_eq!(build.archives, check.archives);
    let with_server = prepare_project_with_server(root).unwrap();
    assert_eq!(build.assignments, with_server.assignments);
    let server = prepare_project_for_server_build(root).unwrap();
    assert_format(&server, None);
    assert!(server.files.contains_key(&vp(CHUNK)));
    assert!(server._terrain_far_temp.is_none());
}

#[test]
fn shared_downgrade_is_global_in_both_scene_orders_and_counts_inactive_instances() {
    let dir = project();
    let root = dir.path();
    put(root, "scenes/crowded.rvescene", scene(17));
    for (a, b) in [("main", "crowded"), ("crowded", "main")] {
        fs::write(root.join("project.rveproject"),format!("id='world'\nname='World'\nversion='1'\n[[scenes]]\npath='/scenes/{a}.rvescene'\n[[scenes]]\npath='/scenes/{b}.rvescene'\n")).unwrap();
        let (check, _) = prepare_project_traced(root).unwrap();
        let build = prepare_project_for_build(root).unwrap();
        assert_eq!(build.assignments, check.assignments);
        assert_format(&build, Some(LEGACY));
        assert_eq!(build.assignments[&vp(LEGACY)], "shared");
        let bytes = fs::read(&build.files[&vp(LEGACY)]).unwrap();
        assert_eq!(TerrainFar::decode(&bytes).unwrap().chunks().len(), 1);
    }
    put(root, "scenes/crowded.rvescene", scene(16));
    assert_format(&prepare_project_for_check(root).unwrap(), Some(REGION));
}

#[test]
fn empty_manifests_count_against_the_scene_share_but_create_no_pages() {
    let dir = project();
    let root = dir.path();
    let mut source = scene(1);
    for i in 1..=21 {
        let name = format!("terrain/empty{i}.rveterrain");
        put(root, &name, desc(0).to_toml().unwrap());
        source += &format!("[[assets]]\npath='/{name}'\n");
        source += &instance(i, &name, false, false);
        if i >= 20 {
            put(root, MAIN, &source);
            let build = prepare_project_for_check(root).unwrap();
            assert_format(&build, Some(if i == 20 { REGION } else { LEGACY }));
        }
    }
    put(root, MANIFEST, desc(0).to_toml().unwrap());
    assert_format(&prepare_project_for_build(root).unwrap(), None);
}

#[test]
fn scatter_buffers_can_decide_format_even_when_the_layer_maps_are_small() {
    let dir = project();
    let root = dir.path();
    put(root, MAIN, scene(11));
    assert_format(&prepare_project_for_build(root).unwrap(), Some(REGION));
    let mut d = desc(1);
    let mut card = TerrainFoliageType::with_kind(0, "Grass", Some(TerrainFoliageKind::Card));
    card.texture = Some("/textures/ground.png".into());
    d.foliage_types.push(card);
    put(root, MANIFEST, d.to_toml().unwrap());
    assert_format(&prepare_project_for_check(root).unwrap(), Some(LEGACY));
    assert_format(&prepare_project_for_build(root).unwrap(), Some(LEGACY));
}

#[test]
fn explicitly_requested_legacy_file_is_rebuilt_even_if_missing_or_empty_and_honors_archive() {
    let dir = project();
    let root = dir.path();
    let source = format!(
        "[[assets]]\npath='/{LEGACY}'\narchive='explicit'\n{}",
        scene(1)
    );
    put(root, MAIN, &source);
    for n in [1, 0] {
        put(root, MANIFEST, desc(n).to_toml().unwrap());
        let check = prepare_project_for_check(root).unwrap();
        for build in [
            prepare_project_for_build(root).unwrap(),
            prepare_project_for_server_build(root).unwrap(),
        ] {
            assert_format(&build, Some(LEGACY));
            assert_eq!(build.assignments[&vp(LEGACY)], "explicit");
            assert_eq!(check.assignments[&vp(LEGACY)], "explicit");
            let bytes = fs::read(&build.files[&vp(LEGACY)]).unwrap();
            assert_eq!(
                TerrainFar::decode(&bytes).unwrap().chunks().len(),
                n as usize
            );
        }
        put(root, LEGACY, "stale");
    }
    put(
        root,
        MAIN,
        format!("{source}[[assets]]\npath='/{REGION}'\n"),
    );
    put(root, REGION, "stale");
    let error = prepare_project_for_build(root).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains(REGION));
}

#[test]
fn heavy_prefab_list_archive_propagates_to_chunks_and_derived_paths() {
    let dir = project();
    let root = dir.path();
    put(root, MAIN, CAMERA);
    fs::write(
        root.join("prefabs.rveprefabs"),
        "[[prefabs]]\npath='/tower.rveprefab'\narchive='tower'\n",
    )
    .unwrap();
    put(
        root,
        "tower.rveprefab",
        format!("{DECLARE}[[objects]]\nid='root'\n"),
    );
    let (check, _) = prepare_project_traced(root).unwrap();
    let build = prepare_project_for_build(root).unwrap();
    assert_eq!(check.assignments, build.assignments);
    for file in [MANIFEST, CHUNK, REGION, "textures/ground.png"] {
        assert_eq!(build.assignments[&vp(file)], "tower", "{file}");
    }
}

fn declared(
    root: &Path,
    n: i32,
    m: i32,
    active: usize,
    inactive: usize,
    no_collision: usize,
) -> String {
    put(root, MANIFEST, desc(n).to_toml().unwrap());
    let mut source = format!("{DECLARE}{CAMERA}");
    for id in 0..active + inactive + no_collision {
        source += &instance(
            id,
            MANIFEST,
            id < active || id >= active + inactive,
            id < active + inactive,
        );
    }
    if m > 0 {
        put(
            root,
            "terrain/second.rveterrain",
            desc(m).to_toml().unwrap(),
        );
        source += "[[assets]]\npath='/terrain/second.rveterrain'\n";
        source += &instance(999, "terrain/second.rveterrain", false, false);
    }
    put(root, MAIN, &source);
    source
}

#[test]
fn server_limits_are_checked_before_opening_chunks() {
    let dir = project();
    let root = dir.path();
    declared(root, 1025, 0, 1, 0, 0);
    for prepare in [
        prepare_project_with_server,
        prepare_project_for_server_build,
    ] {
        let error = prepare(root).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("1025") && error.to_string().contains("1024"),
            "{error}"
        );
    }
    for (chunks, other, active, expected) in [
        (600, 600, 1, "1200"),
        (1024, 0, 5, "5120"),
        (1024, 1, 1, "1025"),
    ] {
        declared(root, chunks, other, active, 0, 0);
        for prepare in [
            prepare_project_for_server_build,
            prepare_project_with_server,
        ] {
            let error = prepare(root).unwrap_err();
            assert_eq!(error.exit_code(), 2);
            assert!(
                error.to_string().contains(MAIN) && error.to_string().contains(expected),
                "{error}"
            );
        }
        // The graphical player reaches the deliberately absent second chunk.
        let error = prepare_project_for_build(root).unwrap_err();
        assert!(error.to_string().contains(".rvetchunk"), "{error}");
    }
}

#[test]
fn large_graphical_manifests_never_downgrade_or_stage_an_explicit_legacy_path() {
    let dir = project();
    let root = dir.path();
    let source = declared(root, 1025, 0, 1, 0, 0);
    put(root, LEGACY, "stale");
    for prepare in [
        prepare_project_for_build,
        prepare_project_for_check,
        prepare_project,
    ] {
        let error = prepare(root).unwrap_err();
        assert!(error.to_string().contains(".rvetchunk"), "{error}");
    }
    put(
        root,
        MAIN,
        format!("[[assets]]\npath='/{LEGACY}'\n{source}"),
    );
    let error = prepare_project_for_check(root).unwrap_err();
    assert!(
        error.to_string().contains(LEGACY) && error.to_string().contains("RVTF v2"),
        "{error}"
    );
    put(root, MAIN, scene(17));
    let error = prepare_project_for_build(root).unwrap_err();
    assert!(
        error.to_string().contains(MANIFEST) && error.to_string().contains("RVTF v2"),
        "{error}"
    );
}

#[test]
fn exact_server_limits_count_unique_paths_and_only_active_colliding_placements() {
    let dir = project();
    let root = dir.path();
    for (chunks, other, active) in [(1024, 0, 4), (512, 512, 8)] {
        let source = declared(root, chunks, other, active, 3, 2);
        let world = World::from_document(&SceneDocument::parse(MAIN, &source).unwrap()).unwrap();
        let mut plans = Terrains::default();
        for (name, count) in [(MANIFEST, chunks), ("terrain/second.rveterrain", other)] {
            plans.plans.insert(
                vp(name),
                Plan {
                    coverage: TerrainCoverage::owned(desc(count)).unwrap(),
                    owners: BTreeSet::new(),
                    size: [2, 2],
                    legacy: false,
                    digest: [0; 32],
                },
            );
        }
        plans
            .scene(&vp(MAIN), &world, true, true, &BTreeMap::new())
            .unwrap();
        let source = source + &instance(998, MANIFEST, true, true);
        let world = World::from_document(&SceneDocument::parse(MAIN, &source).unwrap()).unwrap();
        assert_eq!(
            plans
                .scene(&vp(MAIN), &world, false, true, &BTreeMap::new())
                .unwrap_err()
                .exit_code(),
            2
        );
        plans
            .scene(&vp(MAIN), &world, true, false, &BTreeMap::new())
            .unwrap();
    }
}

#[test]
fn graphical_builds_bound_streamed_chunk_files_without_restricting_server_decode() {
    let dir = project();
    let root = dir.path();
    let coord = ChunkCoord::new(0, 0);
    let chunk = TerrainChunk::new(coord, 0).unwrap();
    let mut bytes = chunk.encode().unwrap();
    // The encoder emits a window descriptor without a content size or dictionary.
    // Pad this single Zstd frame with empty raw blocks (three zero bytes each).
    // A zero dictionary ID of length 0, 1 or 2 aligns the file to exactly 2 MiB.
    let descriptor = engine_terrain::CHUNK_HEADER_LEN + 4;
    assert_eq!(bytes[descriptor], 0);
    let padding = (2 << 20) - bytes.len();
    bytes[descriptor] = (padding % 3) as u8;
    let blocks = descriptor + 2;
    bytes.splice(blocks..blocks, std::iter::repeat_n(0, padding));
    assert_eq!(TerrainChunk::decode(&bytes, coord).unwrap(), chunk);
    put(root, CHUNK, &bytes);
    prepare_project_for_build(root).unwrap();

    bytes.splice(blocks..blocks, [0; 3]);
    assert_eq!(TerrainChunk::decode(&bytes, coord).unwrap(), chunk);
    put(root, CHUNK, &bytes);
    let server = prepare_project_for_server_build(root).unwrap();
    let out = root.join("server");
    build_project_archives(&server, &out, BuildCompression::default(), None).unwrap();
    let archive = Archive::open_file(out.join("scene-main.rvepak")).unwrap();
    assert!(archive.read_all(&vp(CHUNK)).unwrap() == bytes);
    for prepare in [
        prepare_project_for_check,
        prepare_project_for_build,
        prepare_project_with_server,
    ] {
        let Err(error) = prepare(root) else {
            panic!("accepted an oversized streamed chunk")
        };
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains(CHUNK) && error.to_string().contains("2097152"),
            "{error}"
        );
    }
    put(
        root,
        MAIN,
        format!("{}[[assets]]\npath='/{LEGACY}'\n", scene(1)),
    );
    let error = prepare_project_for_build(root).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains(CHUNK));
}

#[test]
fn renderer_limits_use_local_coordinates_and_the_actual_legacy_halo() {
    let dir = project();
    let root = dir.path();
    put(root, MANIFEST, desc(2).to_toml().unwrap());
    for (x, local, q) in [(0, 255, -32768), (1, 1, 32768)] {
        let mut chunk = TerrainChunk::new(ChunkCoord::new(x, 0), 0).unwrap();
        chunk.set_height_q(local, 1, q).unwrap();
        put(
            root,
            &format!("terrain/island.chunks/c_{x}_0.rvetchunk"),
            chunk.encode().unwrap(),
        );
    }
    let mut source = format!("{DECLARE}{CAMERA}");
    for sector in [-9766, 9766] {
        source += &format!(
            "[[objects]]\nid='g{sector}'\nstatic=true\n[objects.transform]\nposition_parts={{sector=[{sector},0,{sector}],offset=[0,0,0]}}\n[objects.terrain]\nterrain='/{MANIFEST}'\n"
        );
    }
    put(root, MAIN, &source);
    assert_format(&prepare_project_for_build(root).unwrap(), Some(REGION));
    put(
        root,
        MAIN,
        format!("{source}[[assets]]\npath='/{LEGACY}'\n"),
    );
    for prepare in [prepare_project_for_build, prepare_project_for_check] {
        let error = prepare(root).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(
            error.to_string().contains("65535") && error.to_string().contains(CHUNK),
            "{error}"
        );
    }
    put(root, MAIN, &source);
    for x in [-32768, -32767, 32767, 32768] {
        let mut d = desc(1);
        let coord = ChunkCoord::new(x, 0);
        d.chunks[0] = coord;
        put(root, MANIFEST, d.to_toml().unwrap());
        let path = chunk_path(&vp(MANIFEST), coord).unwrap();
        put(
            root,
            path.as_str(),
            TerrainChunk::new(coord, 0).unwrap().encode().unwrap(),
        );
        let build = prepare_project_for_build(root);
        if x.abs() > 32767 {
            let error = build.unwrap_err();
            assert_eq!(error.exit_code(), 2);
            assert!(error.to_string().contains(path.as_str()), "{error}");
            assert!(prepare_project_for_server_build(root).is_ok());
        } else {
            build.unwrap();
        }
    }
}

#[test]
fn large_quantized_base_is_legal_for_v2_but_must_fit_legacy_upload_and_finite_height() {
    let dir = project();
    let root = dir.path();
    let mut bytes = fs::read(root.join("Assets").join(CHUNK)).unwrap();
    // The base is part of the uncompressed chunk header.
    bytes[14..18].copy_from_slice(&(i32::MAX - 1).to_le_bytes());
    put(root, CHUNK, bytes);
    assert_format(&prepare_project_for_build(root).unwrap(), Some(REGION));
    put(
        root,
        MAIN,
        format!("{}[[assets]]\npath='/{LEGACY}'\n", scene(1)),
    );
    let error = prepare_project_for_build(root).unwrap_err();
    assert!(error.to_string().contains(CHUNK), "{error}");
    let mut d = desc(1);
    d.height_step = f64::from(f32::MAX);
    put(root, MANIFEST, d.to_toml().unwrap());
    put(root, MAIN, scene(1));
    let error = prepare_project_for_check(root).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains(CHUNK), "{error}");
}

#[test]
fn conflicts_between_derived_namespaces_and_missing_unrelated_far_files_are_input_errors() {
    let dir = project();
    let root = dir.path();
    put(
        root,
        "terrain/island.RVETERRAIN",
        desc(1).to_toml().unwrap(),
    );
    put(
        root,
        MAIN,
        format!(
            "{}[[assets]]\npath='/terrain/island.RVETERRAIN'\n",
            scene(1)
        ),
    );
    let error = prepare_project_for_build(root).unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(error.to_string().contains(LEGACY), "{error}");
    put(
        root,
        MAIN,
        format!("{CAMERA}[[assets]]\npath='/other.rvetfar'\n"),
    );
    let error = prepare_project_for_check(root).unwrap_err();
    assert!(error.to_string().contains("/other.rvetfar"), "{error}");
}

#[test]
fn navigation_on_signed_regions_is_byte_identical_to_the_editor_and_shared_by_both_formats() {
    use engine_nav_scene::NavInputs;
    use engine_terrain::Terrain;
    use std::io::Cursor;
    let dir = project();
    let root = dir.path();
    let mut d = desc(0);
    d.cell_size = 0.25;
    // Region order interleaves x=0 and x=1 differently from global ChunkCoord order.
    d.chunks = [(1, 1), (0, 16), (0, 0), (-1, -1), (1, 0)]
        .map(|(x, z)| ChunkCoord::new(x, z))
        .to_vec();
    let mut terrain = Terrain::new(d.clone()).unwrap();
    for z in 1..256 {
        terrain.set_height_q(257, z, 1024).unwrap();
    }
    put(root, MANIFEST, d.to_toml().unwrap());
    for (&coord, chunk) in terrain.chunks() {
        put(
            root,
            chunk_path(&vp(MANIFEST), coord).unwrap().as_str(),
            chunk.encode().unwrap(),
        );
    }
    let scene = format!("[navigation]\ncell_size=1.0\n{}", scene(1));
    put(root, MAIN, &scene);
    let world = World::from_document(&SceneDocument::parse(MAIN, &scene).unwrap()).unwrap();
    let inputs = NavInputs {
        world: &world,
        models: &[],
        terrain: &|name| (name == MANIFEST).then_some(&terrain),
    };
    let mut editor = Cursor::new(Vec::new());
    engine_nav_scene::bake(inputs, &mut editor, &|| false).unwrap();
    let nav = vp("scenes/main.rvenav");
    let check = prepare_project_for_check(root).unwrap();
    assert!(!root.join(".rve").exists());
    assert!(!check.files.contains_key(&nav));
    let build = prepare_project_for_build(root).unwrap();
    assert_eq!(build.assignments, check.assignments);
    assert_eq!(build.snapshot.regions.len(), 3);
    assert!(
        build
            .assignments
            .contains_key(&vp("terrain/island.chunks/far/r_-1_-1.rvetfar"))
    );
    let out = root.join("out-nav");
    build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
    let archive = Archive::open_file(out.join("scene-main.rvepak")).unwrap();
    assert_eq!(archive.stat(&nav).unwrap().codec, engine_pak::Codec::Zstd);
    assert!(archive.read_all(&nav).unwrap() == *editor.get_ref());
    put(root, MAIN, format!("{scene}[[assets]]\npath='/{LEGACY}'\n"));
    let legacy = prepare_project_for_build(root).unwrap();
    assert_format(&legacy, Some(LEGACY));
    assert_eq!(legacy.files[&nav], build.files[&nav]);
    assert!(fs::read(&legacy.files[&nav]).unwrap() == *editor.get_ref());
    let legacy_out = root.join("out-legacy");
    build_project_archives(&legacy, &legacy_out, BuildCompression::default(), None).unwrap();
    let expected = engine_nav_scene::input_hash(inputs).unwrap();
    for (packed, selected, absent) in [(out, REGION, LEGACY), (legacy_out, LEGACY, REGION)] {
        open_navigation_from_archives(&packed, selected, absent, expected);
    }
}

fn open_navigation_from_archives(root: &Path, selected: &str, absent: &str, hash: [u8; 32]) {
    use engine_resources::{ResourceConfig, ResourceErrorKind, ResourceSystem, SourceMode};
    for source_mode in [SourceMode::Auto, SourceMode::Registry] {
        let expected = (source_mode == SourceMode::Auto).then_some(hash);
        let mut system = ResourceSystem::start(ResourceConfig {
            root: root.to_owned(),
            source_mode,
            ..Default::default()
        })
        .unwrap();
        let handle = system.handle();
        assert!(handle.is_packed());
        let stat = |name: &str| {
            handle
                .stat(format!("/{name}"))
                .and_then(|request| request.wait())
        };
        let len = stat(selected).unwrap().size;
        assert_eq!(
            stat(absent).unwrap_err().kind(),
            ResourceErrorKind::NotFound
        );
        let read = |range| {
            handle
                .read_range(format!("/{selected}"), range)
                .unwrap()
                .wait()
                .unwrap()
        };
        let coord = ChunkCoord::new(0, 0);
        if selected == LEGACY {
            let far = TerrainFar::decode(&read(0..len)).unwrap();
            assert!(far.chunks().iter().any(|chunk| chunk.coord() == coord));
        } else {
            let bytes = handle
                .read_all(format!("/{MANIFEST}"))
                .unwrap()
                .wait()
                .unwrap();
            let desc = TerrainDesc::from_toml(std::str::from_utf8(&bytes).unwrap()).unwrap();
            let coverage = TerrainCoverage::new(&desc).unwrap();
            let home = engine_terrain::FarRegionCoord::of(coord);
            let prefix = read(coverage.region_prefix_range(home, len).unwrap());
            let index = coverage.decode_region_prefix(home, len, &prefix).unwrap();
            let frame = read(index.entry(coord).unwrap().range.clone());
            assert_eq!(index.decode_chunk(coord, &frame).unwrap().coord(), coord);
        }
        let map =
            engine_nav_scene::open_resource(&handle, "/scenes/main.rvenav", expected).unwrap();
        let route = map
            .find_path([10., 0., 10.].into(), [20., 0., 10.].into())
            .unwrap();
        assert_eq!(route.status, engine_nav::PathStatus::Found);
        drop(map);
        system.shutdown().unwrap();
    }
}

fn changed(file: &Path) -> Vec<u8> {
    let original = fs::read(file).unwrap();
    let mut bytes = original.clone();
    bytes[0] ^= 1;
    fs::write(file, bytes).unwrap();
    original
}

fn rejected(build: &ProjectBuild, path: &str) {
    let out = build.project_dir.join("out-changed");
    let error = build_project_archives(build, &out, BuildCompression::default(), None).unwrap_err();
    assert_eq!(error.exit_code(), 2, "{path}: {error}");
    assert!(error.to_string().contains(path), "{path}: {error}");
    assert!(!out.exists());
}

#[test]
fn lit_rejects_a_different_png_revision_even_when_pixels_and_length_match() {
    let dir = project();
    let root = dir.path();
    let ground = vp("textures/ground.png");
    let assets = root.join("Assets");
    let mut bytes = fs::read(assets.join(ground.as_str())).unwrap();
    // The decoder stops at the end of the image. Only the raw revision changes.
    bytes.push(0);
    put(root, ground.as_str(), &bytes);
    let mut resources = engine_resources::ResourceSystem::start(engine_resources::ResourceConfig {
        root: assets,
        source_mode: engine_resources::SourceMode::Loose,
        ..Default::default()
    })
    .unwrap();
    let handle = resources.handle();
    let mut snapshot = Snapshot::default();
    let mut lit = crate::lit::Cooker::new(
        root.to_owned(),
        crate::models::ModelPreparationMode::ReadOnly,
    );
    let header = snapshot.terrain_png(&handle, &ground).unwrap();
    let size = lit.layer_dimensions(&header).unwrap();
    *bytes.last_mut().unwrap() = 1;
    assert_eq!(
        engine_assets::decode_png(&header).unwrap(),
        engine_assets::decode_png(&bytes).unwrap()
    );
    put(root, ground.as_str(), &bytes);
    let error = lit
        .terrain(
            |p| snapshot.terrain_texture(&handle, p),
            &vp(MANIFEST),
            &desc(1),
            size,
        )
        .unwrap_err();
    assert_eq!(error.exit_code(), 2);
    assert!(
        error.to_string().contains(ground.as_str()) && error.to_string().contains("изменился"),
        "{error}"
    );
    assert!(!root.join(".rve").exists());
    resources.shutdown().unwrap();
}

#[test]
fn replaced_layer_or_foliage_png_prevents_server_and_player_publication() {
    let dir = project();
    let root = dir.path();
    let ground = "textures/ground.png";
    let aliases = [
        "textures/normal.png",
        "textures/height.png",
        "textures/grass.png",
    ];
    let original = fs::read(root.join("Assets").join(ground)).unwrap();
    for name in aliases {
        put(root, name, &original);
    }
    let mut d = desc(1);
    d.layers[0].normal = Some(format!("/{}", aliases[0]));
    d.layers[0].height = Some(format!("/{}", aliases[1]));
    let mut card = TerrainFoliageType::with_kind(0, "Grass", Some(TerrainFoliageKind::Card));
    card.texture = Some(format!("/{}", aliases[2]));
    d.foliage_types.push(card);
    put(root, MANIFEST, d.to_toml().unwrap());
    for prepare in [prepare_project_for_server_build, prepare_project_for_build] {
        let build = prepare(root).unwrap();
        for name in std::iter::once(ground).chain(aliases) {
            let file = root.join("Assets").join(name);
            changed(&file);
            rejected(&build, name);
            fs::write(file, &original).unwrap();
        }
    }
}

#[test]
fn same_length_replacements_of_any_navigation_input_or_artifact_prevent_publication() {
    let dir = project();
    let root = dir.path();
    let assets = root.join("Assets");
    crate::models::tests::write_gltf(&assets, "textures/ground.png");
    put(
        root,
        "wall.rveprefab",
        "[[assets]]\npath='/model.gltf'\n[[objects]]\nid='root'\nstatic=true\n[objects.mesh_renderer]\nmodel='/model.gltf'\n[objects.collider]\nshape='triangle_mesh'\n",
    );
    put(
        root,
        MAIN,
        format!(
            "[navigation]\ncell_size=2.0\n[[assets]]\npath='/wall.rveprefab'\n[[instances]]\nid='wall'\nprefab='/wall.rveprefab'\n{}",
            scene(1)
        ),
    );
    let (check, _) = prepare_project_traced(root).unwrap();
    let build = prepare_project_for_build(root).unwrap();
    assert_eq!(build.assignments, check.assignments);
    let nav = "scenes/main.rvenav";
    for name in [
        MAIN,
        "wall.rveprefab",
        "model.gltf",
        "mesh.bin",
        MANIFEST,
        CHUNK,
    ] {
        let file = assets.join(name);
        let original = changed(&file);
        rejected(&build, name);
        fs::write(file, original).unwrap();
    }
    for name in ["model.gltf", nav, REGION] {
        let file = &build.files[&vp(name)];
        let original = changed(file);
        rejected(&build, name);
        fs::write(file, original).unwrap();
    }
    let journal = "terrain/island.chunks/.save-journal";
    put(root, journal, "saving");
    rejected(&build, journal);
    fs::remove_file(assets.join(journal)).unwrap();
    let sidecar = assets.join(nav);
    fs::copy(&build.files[&vp(nav)], &sidecar).unwrap();
    let current = prepare_project_for_build(root).unwrap();
    assert_eq!(
        fs::canonicalize(&current.files[&vp(nav)]).unwrap(),
        fs::canonicalize(&sidecar).unwrap()
    );
    let original = changed(&sidecar);
    rejected(&current, nav);
    fs::write(sidecar, original).unwrap();
    build_project_archives(
        &current,
        &root.join("out-ok"),
        BuildCompression::default(),
        None,
    )
    .unwrap();
}

#[test]
fn raw_revisions_cover_aliases_external_owners_and_staged_paths() {
    let dir = project();
    let root = dir.path();
    let source = scene(1);
    let original = fs::read(root.join("Assets").join(CHUNK)).unwrap();
    let mut other = original.clone();
    other[14] ^= 1;
    put(root, "a.bin", &other);
    for (n, archive) in ["scene-main", "aaa"].into_iter().enumerate() {
        put(
            root,
            MAIN,
            format!("{source}[[assets]]\npath='/a.bin'\narchive='{archive}'\n"),
        );
        let build = prepare_project_for_build(root).unwrap();
        put(root, CHUNK, &other);
        rejected(&build, CHUNK);
        put(root, CHUNK, &original);
        let out = root.join(format!("out-good-{n}"));
        build_project_archives(&build, &out, BuildCompression::default(), None).unwrap();
    }
}

#[test]
fn repeated_halo_and_navigation_reads_reject_even_valid_bytes_from_a_different_revision() {
    let dir = project();
    let root = dir.path().join("Assets");
    let mut d = desc(2);
    d.chunks = vec![ChunkCoord::new(-1, 0), ChunkCoord::new(0, 0)];
    let coverage = TerrainCoverage::new(&d).unwrap();
    let name = vp(MANIFEST);
    let left = chunk_path(&name, d.chunks[0]).unwrap();
    put(
        dir.path(),
        left.as_str(),
        TerrainChunk::new(d.chunks[0], 0).unwrap().encode().unwrap(),
    );
    let mut snapshot = Snapshot::default();
    let mut heights = BTreeMap::new();
    let mut resources = engine_resources::ResourceSystem::start(engine_resources::ResourceConfig {
        root: root.clone(),
        source_mode: engine_resources::SourceMode::Loose,
        ..Default::default()
    })
    .unwrap();
    let handle = resources.handle();
    let mut reader = ChunkReader {
        handle: &handle,
        path: &name,
        heights: &mut heights,
        snapshot: &mut snapshot,
        graphical: true,
    };
    let first = reader
        .region(
            &coverage,
            engine_terrain::FarRegionCoord::of(d.chunks[0]),
            true,
        )
        .unwrap();
    assert!(first.is_some());
    let file = root.join(CHUNK);
    let mut changed = fs::read(&file).unwrap();
    changed[14] ^= 1;
    fs::write(file, changed).unwrap();
    let error = reader
        .region(
            &coverage,
            engine_terrain::FarRegionCoord::of(d.chunks[1]),
            true,
        )
        .unwrap_err();
    assert!(
        error.to_string().contains(CHUNK) && error.to_string().contains("изменился"),
        "{error}"
    );
    let plans = Terrains::default();
    let nav = plans.source(&handle, &snapshot);
    assert!(
        matches!(nav.read(MANIFEST,d.chunks[1]),Err(TerrainReadError::Input(m)) if m.contains(CHUNK)&&m.contains("изменился"))
    );
    resources.shutdown().unwrap();
}

#[test]
fn failed_region_cleans_only_its_own_staging_directory() {
    let dir = project();
    let root = dir.path();
    let mut manifest = desc(1);
    manifest.chunks.push(ChunkCoord::new(32, 0));
    put(root, MANIFEST, manifest.to_toml().unwrap());
    let other = root.join(".rve-build-far-user");
    fs::create_dir(&other).unwrap();
    let error = prepare_project_for_build(root).unwrap_err();
    assert!(error.to_string().contains("c_32_0.rvetchunk"), "{error}");
    let remaining: Vec<_> = fs::read_dir(root)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|file| {
            file.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".rve-build-far-")
        })
        .collect();
    assert_eq!(remaining, [other]);
}

mod packed;
