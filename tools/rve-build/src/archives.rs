use crate::audio::AUDIO_CACHE_LIMIT_BYTES;
use crate::error::BuildError;
use crate::models::{
    MODEL_CACHE_LIMIT_BYTES, ModelPreparationMode, prune_audio_cache, prune_model_cache,
    prune_navigation_cache,
};
use crate::navigation::{NAV_CACHE_LIMIT_BYTES, navigation_cache_dir};
use crate::project::ProjectBuild;
use crate::temporary::TempDir;
use engine_files::VirtualPath;
use engine_pak::{
    ArchiveSetRegistry, BlockCache, BuildCompression, BuildErrorKind, BuildFileInput, BuildOptions,
    Codec, DEFAULT_BLOCK_CACHE_MAX_BYTES, ProgrammaticArchive, build_archive_set_checked,
};
use engine_project::PREFAB_CATALOG_RELEASE_PATH;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Генерируемые файлы релиза в `base`: `/rve/project.toml`, `/rve/assets.toml`, `/rve/prefabs.toml`.
fn reserved_paths() -> [VirtualPath; 3] {
    [
        VirtualPath::parse("/rve/project.toml").expect("constant path"),
        VirtualPath::parse("/rve/assets.toml").expect("constant path"),
        VirtualPath::parse(PREFAB_CATALOG_RELEASE_PATH).expect("constant path"),
    ]
}

/// Проверяет назначения и реестр архивов без записи файлов: зарезервированные пути нельзя
/// назначить ресурсу, а реестр должен собираться из назначений проекта.
pub(crate) fn validate_project_archives(
    project: &ProjectBuild,
) -> Result<ArchiveSetRegistry, BuildError> {
    let reserved = reserved_paths();
    if reserved
        .iter()
        .any(|path| project.assignments.contains_key(path))
    {
        return Err(BuildError::input(
            "Assets не может содержать зарезервированные /rve/project.toml, /rve/assets.toml или /rve/prefabs.toml",
        ));
    }

    let mut registry_paths = project.assignments.clone();
    for path in reserved {
        registry_paths.insert(path, "base".to_owned());
    }
    ArchiveSetRegistry::new(project.archives.clone(), registry_paths)
        .map_err(|error| BuildError::input(format!("ошибка реестра ресурсов: {error}")))
}

/// Каталог кеша сжатых блоков RVEPAK внутри каталога сборки проекта.
pub(crate) fn pak_cache_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".rve").join("pak-cache")
}

/// Открывает кеш сжатых блоков проекта. Кеш только ускоряет повторную упаковку, поэтому
/// ошибка открытия — предупреждение на stderr, и сборка идёт без кеша.
pub(crate) fn open_pak_cache(project_dir: &Path) -> Option<BlockCache> {
    let directory = pak_cache_dir(project_dir);
    match BlockCache::open(&directory, DEFAULT_BLOCK_CACHE_MAX_BYTES) {
        Ok(cache) => Some(cache),
        Err(error) => {
            eprintln!(
                "предупреждение: кеш сжатых блоков {} недоступен, архивы сжимаются заново: {error}",
                directory.display()
            );
            None
        }
    }
}

pub(crate) fn build_project_archives(
    project: &ProjectBuild,
    output: &Path,
    compression: BuildCompression,
    mut cache: Option<&mut BlockCache>,
) -> Result<ArchiveSetRegistry, BuildError> {
    let registry = validate_project_archives(project)?;
    let [project_settings_path, registry_path, prefabs_path] = reserved_paths();

    let generated = TempDir::create(&project.project_dir, "rve-build-generated")?;
    let generated_rve = generated.path().join("rve");
    fs::create_dir_all(&generated_rve).map_err(|error| {
        BuildError::operational(format!(
            "не удалось создать временный каталог {}: {error}",
            generated_rve.display()
        ))
    })?;

    let project_toml = project
        .settings
        .to_toml()
        .map_err(|error| BuildError::input(format!("не удалось сериализовать проект: {error}")))?;
    let registry_toml = registry
        .to_toml()
        .map_err(|error| BuildError::input(format!("ошибка реестра ресурсов: {error}")))?;

    let generated_project = generated_rve.join("project.toml");
    let generated_registry = generated_rve.join("assets.toml");
    fs::write(&generated_project, project_toml).map_err(|error| {
        BuildError::operational(format!(
            "не удалось записать {}: {error}",
            generated_project.display()
        ))
    })?;
    fs::write(&generated_registry, registry_toml).map_err(|error| {
        BuildError::operational(format!(
            "не удалось записать {}: {error}",
            generated_registry.display()
        ))
    })?;

    // Список пишется всегда, даже пустым: runtime читает один формат.
    let prefabs_toml = project.prefabs.to_toml().map_err(|error| {
        BuildError::input(format!(
            "не удалось сериализовать список тяжёлых префабов: {error}"
        ))
    })?;
    let generated_prefabs = generated_rve.join("prefabs.toml");
    fs::write(&generated_prefabs, prefabs_toml).map_err(|error| {
        BuildError::operational(format!(
            "не удалось записать {}: {error}",
            generated_prefabs.display()
        ))
    })?;

    let mut archive_inputs = project
        .archives
        .iter()
        .map(|name| (name.clone(), Vec::<BuildFileInput>::new()))
        .collect::<BTreeMap<_, _>>();
    let mut required = std::collections::BTreeSet::new();
    for (path, source) in &project.files {
        let archive = project
            .assignments
            .get(path)
            .ok_or_else(|| BuildError::input(format!("для ресурса /{path} не назначен архив")))?;
        let mut input = BuildFileInput::new(source, path.clone());
        let extension = Path::new(path.as_str())
            .extension()
            .and_then(|extension| extension.to_str())
            .unwrap_or_default();
        let chunk = extension.eq_ignore_ascii_case("rvetchunk");
        if chunk || extension.eq_ignore_ascii_case("rvetfar") {
            input.codec = Some(Codec::None);
            // An ordinary local alias or an earlier archive can own the physical bytes.
            if chunk || project.snapshot.contains(path) {
                required.insert(path.clone());
            }
        }
        // Видео уже сжато: повторное сжатие только замедляет сборку и чтение частями.
        if engine_scene::is_video_path(path.as_str()) {
            input.codec = Some(Codec::None);
        }
        if project.snapshot.regions.contains(path) {
            input.chunk_size = Some(32 * 1024);
        }
        archive_inputs
            .get_mut(archive)
            .ok_or_else(|| {
                BuildError::input(format!("архив {archive:?} отсутствует в списке сборки"))
            })?
            .push(input);
    }
    archive_inputs
        .get_mut("base")
        .expect("base archive is always included")
        .push(BuildFileInput::new(
            &generated_project,
            project_settings_path,
        ));
    archive_inputs
        .get_mut("base")
        .expect("base archive is always included")
        .push(BuildFileInput::new(&generated_registry, registry_path));
    archive_inputs
        .get_mut("base")
        .expect("base archive is always included")
        .push(BuildFileInput::new(&generated_prefabs, prefabs_path));

    let archives = project
        .archives
        .iter()
        .map(|name| {
            let inputs = archive_inputs
                .remove(name)
                .expect("every declared archive has an input group");
            ProgrammaticArchive {
                name: name.clone(),
                inputs,
            }
        })
        .collect();
    build_archive_set_checked(
        archives,
        output,
        compression,
        BuildOptions::default(),
        cache.as_deref_mut(),
        &required,
        |report| {
            project
                .snapshot
                .verify(&project.project_dir.join("Assets"), report)
                .map_err(|error| {
                    if error.exit_code() == 2 {
                        engine_pak::BuildError::input(error.to_string())
                    } else {
                        engine_pak::BuildError::operational(error.to_string())
                    }
                })
        },
    )
    .map_err(|error| {
        let message = format!("не удалось собрать архивы: {error}");
        match error.kind() {
            BuildErrorKind::Input => BuildError::input(message),
            BuildErrorKind::Operational => BuildError::operational(message),
        }
    })?;
    if let Some(cache) = cache
        && let Err(error) = cache.prune()
    {
        eprintln!(
            "предупреждение: не удалось ограничить размер кеша {}: {error}",
            cache.root().display()
        );
    }

    if project.model_preparation_mode == ModelPreparationMode::Build
        && let Err(error) = prune_model_cache(&project.project_dir, MODEL_CACHE_LIMIT_BYTES)
    {
        eprintln!(
            "предупреждение: не удалось ограничить размер кеша готовых моделей {}: {error}",
            project.project_dir.join(".rve/model-cache").display()
        );
    }
    if project.model_preparation_mode == ModelPreparationMode::Build
        && let Err(error) = crate::models::prune_cache_at(
            &project.project_dir.join(".rve/texture-cache"),
            "ktx2",
            MODEL_CACHE_LIMIT_BYTES,
            |p| fs::remove_file(p),
        )
    {
        eprintln!("Lit cache: {error}");
    }
    if project.model_preparation_mode == ModelPreparationMode::Build
        && let Err(error) = prune_audio_cache(&project.project_dir, AUDIO_CACHE_LIMIT_BYTES)
    {
        eprintln!(
            "предупреждение: не удалось ограничить размер кеша готового звука {}: {error}",
            project.project_dir.join(".rve/audio-cache").display()
        );
    }
    if project.model_preparation_mode == ModelPreparationMode::Build
        && let Err(error) = prune_navigation_cache(&project.project_dir, NAV_CACHE_LIMIT_BYTES)
    {
        eprintln!(
            "предупреждение: не удалось ограничить размер кеша навигации {}: {error}",
            navigation_cache_dir(&project.project_dir).display()
        );
    }

    Ok(registry)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::build_project_archives;
    use crate::player::validate_staged_archives;
    use crate::project::prepare_project_for_build as prepare_project;
    use crate::temporary::TempDir;
    use engine_assets::{Assets, is_prebuilt_model};
    use engine_audio::{decode::decode as decode_audio, prepared};
    use engine_files::VirtualPath;
    use engine_pak::{
        Archive, ArchiveCatalog, ArchiveLimits, ArchiveSetRegistry, BuildCompression,
        CatalogLimits, Codec,
    };
    use engine_resources::{ResourceConfig, ResourceSystem, SourceMode};
    use engine_terrain::{
        ChunkCoord, FarRegionCoord, Terrain, TerrainChunk, TerrainCoverage, TerrainDesc,
        TerrainLayer,
    };
    use png::{BitDepth, ColorType, Encoder};
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::AtomicBool;

    fn write_png(path: &Path, width: u32, height: u32, rgba: [u8; 4]) {
        let mut bytes = Vec::new();
        let mut encoder = Encoder::new(&mut bytes, width, height);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        let pixels = rgba.repeat((width * height) as usize);
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
        fs::write(path, bytes).unwrap();
    }

    pub(crate) fn create_terrain_project(root: &Path) -> Vec<u8> {
        let assets = root.join("Assets");
        for directory in ["scenes", "terrain/island.chunks", "textures"] {
            fs::create_dir_all(assets.join(directory)).unwrap();
        }
        fs::write(
            root.join("project.rveproject"),
            "id = \"terrain-test\"\nname = \"Terrain Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        fs::write(
            assets.join("scenes/main.rvescene"),
            "[[assets]]\npath = \"/terrain/island.rveterrain\"\n\n[[objects]]\nid = \"camera\"\n[objects.camera]\n\n[[objects]]\nid = \"island\"\nstatic = true\n[objects.terrain]\nterrain = \"/terrain/island.rveterrain\"\n",
        )
        .unwrap();
        let coord = ChunkCoord::new(0, 0);
        let mut desc =
            TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/textures/ground.png")]);
        desc.chunks.push(coord);
        let terrain = Terrain::new(desc).unwrap();
        fs::write(
            assets.join("terrain/island.rveterrain"),
            terrain.desc().to_toml().unwrap(),
        )
        .unwrap();
        let chunk = terrain.chunk(coord).unwrap().encode().unwrap();
        fs::write(assets.join("terrain/island.chunks/c_0_0.rvetchunk"), &chunk).unwrap();
        write_png(
            &assets.join("textures/ground.png"),
            2,
            2,
            [100, 130, 90, 255],
        );
        chunk
    }

    fn write_fixture_fbx(path: &Path, texture: Option<&str>) {
        let mut objects = String::from(
            r#"Geometry: 1000, "Geometry::Quad", "Mesh" {
 Vertices: *12 { a: -1,-1,0,1,-1,0,1,1,0,-1,1,0 }
 PolygonVertexIndex: *4 { a: 0,1,2,-4 }
 GeometryVersion: 124
 LayerElementUV: 0 {
  Version: 101
  Name: "UVMap"
  MappingInformationType: "ByPolygonVertex"
  ReferenceInformationType: "IndexToDirect"
  UV: *8 { a: 0,0,1,0,1,1,0,1 }
  UVIndex: *4 { a: 0,1,2,3 }
 }
 Layer: 0 { Version: 100
  LayerElement: { Type: "LayerElementUV" TypedIndex: 0 }
 }
}
Model: 2000, "Model::Quad", "Mesh" { Version: 232 }
Material: 3000, "Material::Paint", "" { Version: 102 ShadingModel: "lambert" }
"#,
        );
        let mut connections =
            String::from("C: \"OO\",1000,2000\nC: \"OO\",2000,0\nC: \"OO\",3000,2000\n");
        if let Some(texture) = texture {
            objects.push_str(&format!(
                "Texture: 4000, \"Texture::Paint\", \"\" {{ Type: \"TextureVideoClip\" FileName: \"{texture}\" RelativeFilename: \"{texture}\" }}\n"
            ));
            connections.push_str("C: \"OP\",4000,3000, \"DiffuseColor\"\n");
        }
        let fbx = format!(
            "; FBX 7.4.0 project file\nFBXHeaderExtension: {{ FBXHeaderVersion: 1003 FBXVersion: 7400 }}\nGlobalSettings: {{ Version: 1000 }}\nObjects: {{\n{objects}}}\nConnections: {{\n{connections}}}\n"
        );
        fs::write(path, fbx).unwrap();
    }

    fn wav_mono_16(samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&22_050_u32.to_le_bytes());
        bytes.extend_from_slice(&44_100_u32.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    fn ogg_crc(bytes: &[u8]) -> u32 {
        let mut crc = 0_u32;
        for byte in bytes {
            crc ^= u32::from(*byte) << 24;
            for _ in 0..8 {
                crc = if crc & 0x8000_0000 == 0 {
                    crc << 1
                } else {
                    (crc << 1) ^ 0x04c1_1db7
                };
            }
        }
        crc
    }

    fn rechecksum_ogg(bytes: &mut [u8]) {
        let mut page_start = 0;
        while page_start < bytes.len() {
            assert_eq!(&bytes[page_start..page_start + 4], b"OggS");
            let segment_count = usize::from(bytes[page_start + 26]);
            let segment_table_end = page_start + 27 + segment_count;
            let body_len = bytes[page_start + 27..segment_table_end]
                .iter()
                .map(|length| usize::from(*length))
                .sum::<usize>();
            let page_end = segment_table_end + body_len;
            bytes[page_start + 22..page_start + 26].fill(0);
            let crc = ogg_crc(&bytes[page_start..page_end]);
            bytes[page_start + 22..page_start + 26].copy_from_slice(&crc.to_le_bytes());
            page_start = page_end;
        }
    }

    fn ogg_with_channels(source: &[u8], channels: u8) -> Vec<u8> {
        let mut bytes = source.to_vec();
        let ident = bytes
            .windows(7)
            .position(|window| window == b"\x01vorbis")
            .unwrap();
        bytes[ident + 11] = channels;
        rechecksum_ogg(&mut bytes);
        bytes
    }

    fn ogg_with_serial(source: &[u8], serial: u32) -> Vec<u8> {
        let mut bytes = source.to_vec();
        let mut page_start = 0;
        while page_start < bytes.len() {
            bytes[page_start + 14..page_start + 18].copy_from_slice(&serial.to_le_bytes());
            let segment_count = usize::from(bytes[page_start + 26]);
            let segment_table_end = page_start + 27 + segment_count;
            let body_len = bytes[page_start + 27..segment_table_end]
                .iter()
                .map(|length| usize::from(*length))
                .sum::<usize>();
            page_start = segment_table_end + body_len;
        }
        rechecksum_ogg(&mut bytes);
        bytes
    }

    pub(crate) fn create_demo_like_project(root: &Path) {
        let assets = root.join("Assets");
        for path in [
            "scenes",
            "models",
            "textures",
            "icons",
            "scripts",
            "cameras",
            "prefabs",
            "environment",
        ] {
            fs::create_dir_all(assets.join(path)).unwrap();
        }
        fs::write(
            root.join("project.rveproject"),
            "id = \"test-game\"\nname = \"Test Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n[[scenes]]\npath = \"/scenes/second.rvescene\"\n[[scenes]]\npath = \"/scenes/draft.rvescene\"\nenabled = false\n",
        )
        .unwrap();
        fs::write(
            root.join("bootstrap.rves"),
            "WindowSizeX=640\nWindowSizeY=480\nAppIcon=/icons/app.png\n",
        )
        .unwrap();
        let scene_body = |extra_assets: &str, model: &str| {
            format!(
                "[[assets]]\npath = \"/models/shared.fbx\"\n[[assets]]\npath = \"/scripts/rotate.lua\"\n[[assets]]\npath = \"/cameras/shared.camerasettings\"\n{extra_assets}\n[[objects]]\nid = \"camera\"\n[objects.camera]\nsettings = \"/cameras/shared.camerasettings\"\n\n[[objects]]\nid = \"light\"\n[objects.directional_light]\nshadows = true\nshadow_distance = 80.0\nshadow_cascades = 4\n[[objects]]\nid = \"mesh\"\n[objects.mesh_renderer]\nmodel = \"{model}\"\n[[objects.lite_scripts]]\npath = \"/scripts/rotate.lua\"\n"
            )
        };
        let main_scene = scene_body(
            "[[assets]]\npath = \"/textures/main-only.png\"\n[[assets]]\npath = \"/prefabs/environment.rveprefab\"\n",
            "/models/shared.fbx",
        );
        fs::write(
            assets.join("scenes/main.rvescene"),
            format!(
                "{main_scene}\n[[instances]]\nid = \"sky\"\nprefab = \"/prefabs/environment.rveprefab\"\n"
            ),
        )
        .unwrap();
        fs::write(
            assets.join("scenes/second.rvescene"),
            scene_body(
                "[[assets]]\npath = \"/models/props.fbx\"\narchive = \"props\"\n",
                "/models/props.fbx",
            ),
        )
        .unwrap();
        fs::write(
            assets.join("scenes/draft.rvescene"),
            "this is intentionally invalid",
        )
        .unwrap();
        fs::write(
            assets.join("prefabs/environment.rveprefab"),
            "[[assets]]\npath = \"/environment/sky.hdr\"\n\n[[objects]]\nid = \"environment\"\n[objects.environment]\nhdr = \"/environment/sky.hdr\"\n",
        )
        .unwrap();
        fs::write(
            assets.join("environment/sky.hdr"),
            b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 1 +X 2\x80\x80\x80\x81\x80\x80\x80\x81",
        )
        .unwrap();
        write_fixture_fbx(
            &assets.join("models/shared.fbx"),
            Some("../textures/shared.png"),
        );
        write_fixture_fbx(&assets.join("models/props.fbx"), None);
        write_fixture_fbx(&assets.join("models/draft.fbx"), None);
        fs::write(assets.join("scripts/rotate.lua"), "return {}\n").unwrap();
        fs::write(
            assets.join("cameras/shared.camerasettings"),
            "[projection]\nfov_deg = 55.0\n",
        )
        .unwrap();
        write_png(
            &assets.join("textures/shared.png"),
            2,
            2,
            [255, 64, 32, 255],
        );
        write_png(
            &assets.join("textures/main-only.png"),
            1,
            1,
            [96, 96, 96, 255],
        );
        write_png(&assets.join("textures/unused.png"), 1, 1, [0, 0, 0, 255]);
        write_png(&assets.join("icons/app.png"), 256, 256, [32, 96, 192, 255]);
    }

    fn file_assignments(registry: &ArchiveSetRegistry) -> BTreeMap<String, String> {
        registry
            .assets()
            .iter()
            .map(|(path, archive)| (format!("/{path}"), archive.clone()))
            .collect()
    }

    const HERO: &str = r#"
[[assets]]
path = "/skin.fbx"
auto_character = true
[[assets]]
path = "/bend.fbx"
auto_character = true
[[assets]]
path = "/removed.fbx"
auto_character = true
[[objects]]
id = "actor"
[objects.mesh_renderer]
model = "/skin.fbx"
[objects.animator]
clips = ["/bend.fbx"]
"#;

    fn character_project() -> TempDir {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-actor").unwrap();
        fs::write(
            root.path().join("project.rveproject"),
            "id = 'game'\nname = 'Game'\nversion = '1'\n[[scenes]]\npath = '/main.rvescene'\n",
        )
        .unwrap();
        fs::write(root.path().join("bootstrap.rves"), "").unwrap();
        let assets = root.path().join("Assets");
        fs::create_dir(&assets).unwrap();
        fs::write(
            assets.join("skin.fbx"),
            include_bytes!("../../../engine/engine-assets/tests/fixtures/skin_chain.fbx"),
        )
        .unwrap();
        fs::write(
            assets.join("bend.fbx"),
            include_bytes!("../../../engine/engine-assets/tests/fixtures/bend_clip.fbx"),
        )
        .unwrap();
        root
    }

    const CAMERA: &str = "[[objects]]\nid = 'camera'\n[objects.camera]\n";

    #[test]
    fn auto_character_assets_follow_replacements_and_removal_without_changing_manual_assets() {
        use crate::project::{prepare_project_for_server_build, prepare_project_traced};

        let root = character_project();
        let assets = root.path().join("Assets");
        let scene = assets.join("main.rvescene");
        let path = |name: &str| VirtualPath::parse(name).unwrap();
        fs::copy(assets.join("skin.fbx"), assets.join("other.fbx")).unwrap();
        let replacement = HERO.replace("model = \"/skin.fbx\"", "model = '/other.fbx'");
        let manual = "[[assets]]\npath = '/other.fbx'\n";
        fs::write(&scene, format!("{manual}{CAMERA}{replacement}")).unwrap();
        let (project, trace) = prepare_project_traced(root.path()).unwrap();
        assert!(!project.assignments.contains_key(&path("skin.fbx")));
        assert!(!trace.reasons.contains_key(&path("skin.fbx")));
        assert_eq!(project.assignments[&path("bend.fbx")], "scene-main");
        let without_clip = HERO.replace("clips = [\"/bend.fbx\"]", "clips = []");
        fs::write(&scene, format!("{CAMERA}{without_clip}")).unwrap();
        let server = prepare_project_for_server_build(root.path()).unwrap();
        assert!(server.files.contains_key(&path("skin.fbx")));
        assert!(!server.files.contains_key(&path("bend.fbx")));
        let registrations = HERO.split_once("[[objects]]").unwrap().0;
        fs::write(&scene, format!("{manual}{registrations}{CAMERA}")).unwrap();
        let empty = prepare_project(root.path()).unwrap();
        assert_eq!(empty.files.len(), 2);
        assert!(empty.files.contains_key(&path("other.fbx")));
        fs::write(&scene, format!("{registrations}[[assets]]\npath = '/other.fbx'\nauto_character = true\narchive = 'manual'\n{CAMERA}")).unwrap();
        assert_eq!(
            prepare_project(root.path()).unwrap().assignments[&path("other.fbx")],
            "manual"
        );
    }

    #[test]
    fn auto_character_cannot_exclude_an_attached_lua_script() {
        let root = character_project();
        let assets = root.path().join("Assets");
        let scene = assets.join("main.rvescene");
        fs::write(assets.join("ref.lua"), "return {}").unwrap();
        let text = format!(
            "[[assets]]\npath = '/ref.lua'\nauto_character = true\n{CAMERA}[[objects.lite_scripts]]\npath = '/ref.lua'\n"
        );
        fs::write(&scene, &text).unwrap();
        let error = prepare_project(root.path()).err().unwrap().to_string();
        assert!(error.contains("auto_character") && error.contains("/ref.lua"));

        fs::write(&scene, text.replace("true", "false")).unwrap();
        let project = prepare_project(root.path()).unwrap();
        let script = VirtualPath::parse("ref.lua").unwrap();
        assert!(project.files.contains_key(&script));
    }

    #[test]
    fn auto_character_lua_defaults_and_asset_arrays_are_owner_specific() {
        use crate::project::{Owner, prepare_project_traced};
        let root = character_project();
        let assets = root.path().join("Assets");
        fs::write(root.path().join("project.rveproject"),
            "id = 'game'\nname = 'Game'\nversion = '1'\n[[scenes]]\npath = '/main.rvescene'\n[[scenes]]\npath = '/other.rvescene'\n").unwrap();
        let registrations = HERO.split_once("[[objects]]").unwrap().0;
        fs::write(
            assets.join("other.rvescene"),
            format!(
                "{CAMERA}{}",
                registrations.replacen("auto_character = true", "", 1)
            ),
        )
        .unwrap();
        fs::write(assets.join("main.rvescene"), format!(
            "{registrations}[[assets]]\npath = '/ref.lua'\n{CAMERA}[[objects.lite_scripts]]\npath = '/ref.lua'\nparams = {{ clips = [{{ asset = '/bend.fbx' }}] }}\n"
        )).unwrap();
        fs::write(
            assets.join("ref.lua"),
            r#"return { properties = {
            model = { type = "asset", asset = "model", default = "/skin.fbx" },
            clips = { type = "array", of = { type = "asset", asset = "model" } },
        } }"#,
        )
        .unwrap();
        let (project, trace) = prepare_project_traced(root.path()).unwrap();
        let path = |name: &str| VirtualPath::parse(name).unwrap();
        assert_eq!(project.assignments[&path("skin.fbx")], "shared");
        assert_eq!(project.assignments[&path("bend.fbx")], "scene-main");
        let edges = trace.edges_from(&Owner::Scene(1), &path("other.rvescene"));
        assert_eq!(edges.len(), 1);
        assert_eq!(edges[0].to, path("skin.fbx"));
    }

    #[test]
    fn auto_character_instanced_prefab_can_also_spawn_without_overrides() {
        let root = character_project();
        let assets = root.path().join("Assets");
        write_fixture_fbx(&assets.join("other.fbx"), None);
        fs::write(assets.join("actor.rveprefab"), HERO).unwrap();
        fs::write(
            assets.join("main.rvescene"),
            r#"
[[assets]]
path = '/actor.rveprefab'
[[assets]]
path = '/other.fbx'
auto_character = true
[[instances]]
id = 'npc'
prefab = '/actor.rveprefab'
[[instances.overrides]]
target = 'actor'
mesh_renderer = { model = '/other.fbx' }
animator = { clips = [] }
[[objects]]
id = 'camera'
[objects.camera]
"#,
        )
        .unwrap();
        for build in [
            crate::project::prepare_project(root.path()).unwrap(),
            prepare_project(root.path()).unwrap(),
        ] {
            for name in ["other.fbx", "skin.fbx", "bend.fbx"] {
                assert_eq!(
                    build.assignments[&VirtualPath::parse(name).unwrap()],
                    "scene-main"
                );
            }
        }
        // A prefab with a camera can only appear with the instance's overrides.
        let main = assets.join("main.rvescene");
        let text = fs::read_to_string(&main).unwrap();
        fs::write(&main, text.split_once("[[objects]]").unwrap().0).unwrap();
        fs::write(
            assets.join("actor.rveprefab"),
            format!("{HERO}[[objects]]\nid = 'eyes'\nparent = 'actor'\n[objects.camera]\n"),
        )
        .unwrap();
        let build = prepare_project(root.path()).unwrap();
        for name in ["skin.fbx", "bend.fbx"] {
            assert!(!build.files.contains_key(&VirtualPath::parse(name).unwrap()));
        }
    }

    #[test]
    fn auto_character_assets_follow_nested_spawn_templates_in_the_actual_archives() {
        use engine_scene::{PrefabTemplate, SceneDocument, World, expand};
        for heavy in [false, true] {
            let root = character_project();
            let assets = root.path().join("Assets");
            let actor = "path = '/spawn.rveprefab'\n";
            let main = if heavy {
                fs::write(
                    root.path().join("prefabs.rveprefabs"),
                    format!("[[prefabs]]\n{actor}archive = 'actors'\nmax_instances = 3\n"),
                )
                .unwrap();
                String::new()
            } else {
                format!("[[assets]]\n{actor}")
            } + CAMERA;
            fs::write(assets.join("main.rvescene"), &main).unwrap();
            fs::write(assets.join("spawn.rveprefab"),
                "[[assets]]\npath = '/actor.rveprefab'\n[[instances]]\nid = 'unit'\nprefab = '/actor.rveprefab'\n").unwrap();
            fs::write(assets.join("actor.rveprefab"), HERO).unwrap();
            let project = prepare_project(root.path()).unwrap();
            let out = root.path().join("out-assets");
            let registry =
                build_project_archives(&project, &out, BuildCompression::default(), None).unwrap();
            validate_staged_archives(&out).unwrap();
            let catalog = ArchiveCatalog::open_directory(
                &out,
                ArchiveLimits::default(),
                CatalogLimits::default(),
            )
            .unwrap();
            catalog.verify().unwrap();
            let path = |name: &str| VirtualPath::parse(name).unwrap();
            let removed = path("removed.fbx");
            assert!(!registry.assets().contains_key(&removed));
            assert!(catalog.read_all(&removed).is_err());
            for name in ["skin.fbx", "bend.fbx", "spawn.rveprefab", "actor.rveprefab"] {
                assert_eq!(
                    registry.assets()[&path(name)],
                    if heavy { "actors" } else { "scene-main" }
                );
            }
            let read = |p: &VirtualPath| String::from_utf8(catalog.read_all(p).unwrap()).unwrap();
            let scene = read(&path("main.rvescene"));
            assert_eq!(scene, main);
            assert_eq!(read(&path("actor.rveprefab")), HERO);
            let scene = SceneDocument::parse("main", &scene).unwrap();
            let expanded = expand(&scene, &mut |p| {
                SceneDocument::parse_prefab(p.as_str(), &read(p))
            })
            .unwrap();
            let mut world = World::from_document(&expanded.document).unwrap();
            let template =
                PrefabTemplate::load(&path("spawn.rveprefab"), &mut |p| Ok(read(p))).unwrap();
            template.check_spawnable().unwrap();
            let reserved = vec![world.reserve_object()];
            world
                .spawn(reserved, &template, Default::default())
                .unwrap();
            let mut resources = ResourceSystem::start(ResourceConfig {
                root: out,
                source_mode: SourceMode::Registry,
                ..ResourceConfig::default()
            })
            .unwrap();
            let runtime = Assets::with_resources(resources.handle());
            let actor = &template.objects()[0];
            runtime
                .load_model(actor.mesh_renderer.as_ref().unwrap().model.as_str())
                .unwrap();
            runtime
                .load_animations(actor.animator.as_ref().unwrap().clips[0].as_str())
                .unwrap();
            resources.shutdown().unwrap();
        }
    }

    #[test]
    fn mesh_particle_models_of_a_scene_and_a_prefab_are_packed() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-mesh-particles").unwrap();
        create_demo_like_project(root.path());
        let assets = root.path().join("Assets");
        write_fixture_fbx(&assets.join("models/chunk.fbx"), None);
        let debris = |id: &str, model: &str| {
            format!(
                "\n[[assets]]\npath = \"{model}\"\n[[objects]]\nid = \"{id}\"\n[objects.mesh_renderer]\nmodel = \"{model}\"\n[objects.particle_emitter]\nrender_mode = \"mesh\"\nshape = {{ kind = \"segment\", length = 4.0, angle = 0.4 }}\n"
            )
        };
        fs::write(
            assets.join("prefabs/debris.rveprefab"),
            debris("chunks", "/models/chunk.fbx"),
        )
        .unwrap();
        let scene = assets.join("scenes/main.rvescene");
        let text = fs::read_to_string(&scene).unwrap()
            + &debris("rocks", "/models/draft.fbx")
            + "[[assets]]\npath = \"/prefabs/debris.rveprefab\"\n[[instances]]\nid = \"debris\"\nprefab = \"/prefabs/debris.rveprefab\"\n";
        fs::write(&scene, text).unwrap();
        let project = prepare_project(root.path()).unwrap();
        let archives_dir = root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        validate_staged_archives(&archives_dir).unwrap();
        let assignments = file_assignments(&registry);
        for path in ["/models/draft.fbx", "/models/chunk.fbx"] {
            assert_eq!(assignments[path], "scene-main");
        }
    }

    #[test]
    fn precise_scenes_are_packed_unchanged_with_one_warning_per_file() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-precise").unwrap();
        create_demo_like_project(root.path());
        assert_eq!(
            prepare_project(root.path()).unwrap().precision_warnings,
            Vec::<String>::new()
        );
        let assets = root.path().join("Assets");
        let far = "position_parts = { sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }";
        let lock = format!("[[objects]]\nid = \"lock\"\n[objects.transform]\n{far}\n");
        let door = "[[assets]]\npath = \"/prefabs/lock.rveprefab\"\n[[objects]]\nid = \"door\"\n[[instances]]\nid = \"lock\"\nparent = \"door\"\nprefab = \"/prefabs/lock.rveprefab\"\n";
        fs::write(assets.join("prefabs/lock.rveprefab"), &lock).unwrap();
        fs::write(assets.join("prefabs/door.rveprefab"), door).unwrap();
        // Первая сцена содержит экземпляр, вторая и третья объявляют префаб только для spawn.
        let declared = "[[assets]]\npath = \"/prefabs/door.rveprefab\"\n";
        let main = assets.join("scenes/main.rvescene");
        let scene = declared.to_owned()
            + &fs::read_to_string(&main).unwrap()
            + "[[instances]]\nid = \"door\"\nprefab = \"/prefabs/door.rveprefab\"\n";
        fs::write(&main, &scene).unwrap();
        let second = assets.join("scenes/second.rvescene");
        let second_text = declared.to_owned() + &fs::read_to_string(&second).unwrap();
        fs::write(&second, &second_text).unwrap();
        fs::write(assets.join("scenes/draft.rvescene"), &second_text).unwrap();
        let settings = root.path().join("project.rveproject");
        let text = fs::read_to_string(&settings).unwrap();
        fs::write(&settings, text.replace("enabled = false\n", "")).unwrap();

        let project = prepare_project(root.path()).unwrap();
        let warnings = &project.precision_warnings;
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].starts_with("/scenes/main.rvescene: объект door.lock: "),
            "{warnings:?}"
        );
        assert!(
            warnings[1].starts_with("/prefabs/door.rveprefab: объект lock: "),
            "{warnings:?}"
        );

        let archives_dir = root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        let assignments = file_assignments(&registry);
        for (path, expected) in [
            ("/scenes/main.rvescene", scene.as_str()),
            ("/prefabs/lock.rveprefab", lock.as_str()),
        ] {
            let archive =
                Archive::open_file(archives_dir.join(format!("{}.rvepak", assignments[path])))
                    .unwrap();
            let packed = archive
                .read_all(&VirtualPath::parse(path).unwrap())
                .unwrap();
            assert_eq!(String::from_utf8(packed).unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn builds_and_validates_a_demo_like_archive_set_without_compiling_player() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-project").unwrap();
        create_demo_like_project(project_root.path());
        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        validate_staged_archives(&archives_dir).unwrap();

        assert_eq!(
            registry.archives(),
            ["base", "shared", "props", "scene-main"]
        );
        let catalog = ArchiveCatalog::open_directory(
            &archives_dir,
            ArchiveLimits::default(),
            CatalogLimits::default(),
        )
        .unwrap();
        let base = Archive::open_file(archives_dir.join("base.rvepak")).unwrap();
        let registry_path = VirtualPath::parse("/rve/assets.toml").unwrap();
        let registry_text = String::from_utf8(base.read_all(&registry_path).unwrap()).unwrap();
        let base_registry = ArchiveSetRegistry::parse(&registry_text).unwrap();
        assert_eq!(base_registry, registry);
        let settings_path = VirtualPath::parse("/rve/project.toml").unwrap();
        assert!(
            base.read_all(&settings_path)
                .unwrap()
                .windows(4)
                .any(|value| value == b"name")
        );

        let mut ids = BTreeMap::new();
        for name in registry.archives() {
            let archive = Archive::open_file(archives_dir.join(format!("{name}.rvepak"))).unwrap();
            ids.insert(name.clone(), archive.archive_id());
            drop(archive);
        }
        registry
            .validate_against_catalog(&catalog, &ids, &archives_dir)
            .unwrap();
        catalog.validate().unwrap();

        let assignments = file_assignments(&registry);
        assert_eq!(assignments["/models/shared.fbx"], "shared");
        assert_eq!(assignments["/textures/shared.png"], "shared");
        assert_eq!(assignments["/models/props.fbx"], "props");
        assert_eq!(assignments["/icons/app.png"], "base");
        assert_eq!(assignments["/textures/main-only.png"], "scene-main");
        assert_eq!(assignments["/environment/sky.hdr"], "scene-main");
        assert_eq!(assignments["/prefabs/environment.rveprefab"], "scene-main");
        assert_eq!(assignments["/scenes/main.rvescene"], "base");
        assert!(!assignments.contains_key("/scenes/draft.rvescene"));
        assert!(!assignments.contains_key("/models/draft.fbx"));
        assert!(!assignments.contains_key("/textures/unused.png"));
        assert!(
            !catalog
                .read_all(&VirtualPath::parse("/icons/app.png").unwrap())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn tree_and_external_leaves_load_from_the_registry() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-tree").unwrap();
        create_demo_like_project(root.path());
        let assets = root.path().join("Assets");
        let scene = assets.join("scenes/main.rvescene");
        let source = fs::read_to_string(&scene)
            .unwrap()
            .replace("/models/shared.fbx", "/oak.rvetree");
        fs::write(scene, source).unwrap();
        let tree = assets.join("oak.rvetree");
        fs::write(
            &tree,
            "version = 1\nstyle = 'ps1'\n[leaves]\ntexture = '/leaf.png'",
        )
        .unwrap();
        let error = prepare_project(root.path()).err().unwrap().to_string();
        assert!(
            error.contains("/oak.rvetree") && error.contains("leaf.png"),
            "{error}"
        );
        write_png(&assets.join("leaf.png"), 2, 2, [90, 140, 10, 255]);
        let project = prepare_project(root.path()).unwrap();
        let out = root.path().join("out");
        build_project_archives(&project, &out, BuildCompression::default(), None).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: out,
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        let runtime = Assets::with_resources(resources.handle());
        assert_eq!(
            runtime.load_model("/oak.rvetree").unwrap(),
            Assets::new(&assets).load_model("/oak.rvetree").unwrap()
        );
        resources.shutdown().unwrap();
        fs::write(tree, "version = 2").unwrap();
        let error = prepare_project(root.path()).err().unwrap().to_string();
        assert!(error.contains("/oak.rvetree"), "{error}");
    }

    #[test]
    fn decal_only_material_packs_its_png_and_lit_payload() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-decal-scene").unwrap();
        create_demo_like_project(root.path());
        let assets = root.path().join("Assets");
        fs::write(
            assets.join("scenes/main.rvescene"),
            r#"
[[assets]]
path = "/stamp.rvemat"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "stamp"
[objects.decal]
size = [1.0, 1.0, 1.0]
material = "/stamp.rvemat"
"#,
        )
        .unwrap();
        fs::write(
            assets.join("stamp.rvemat"),
            "[properties]\nbase_color_texture = '/textures/stamp.png'\n",
        )
        .unwrap();
        write_png(&assets.join("textures/stamp.png"), 8, 8, [22, 64, 120, 128]);
        let project = prepare_project(root.path()).unwrap();
        for asset in [
            "/stamp.rvemat",
            "/textures/stamp.png",
            "/rve/lit/v1/textures/stamp.png.maps",
        ] {
            let path = VirtualPath::parse(asset).unwrap();
            assert_eq!(project.assignments[&path], "scene-main");
            assert!(project.files.contains_key(&path));
        }
        assert!(
            project
                .files
                .keys()
                .any(|path| path.as_str().starts_with("rve/lit/v1/scene-main/")
                    && path.as_str().ends_with(".ktx2"))
        );
    }

    #[test]
    fn projector_images_of_a_scene_prefab_and_override_are_packed_and_readable() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-projector-scene").unwrap();
        create_demo_like_project(root.path());
        let assets = root.path().join("Assets");
        fs::write(
            assets.join("scenes/main.rvescene"),
            r#"
[[assets]]
path = "/models/shared.fbx"
[[assets]]
path = "/textures/wall.png"
[[assets]]
path = "/textures/override.png"
[[assets]]
path = "/prefabs/beam.rveprefab"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "wall"
[objects.mesh_renderer]
model = "/models/shared.fbx"
texture = "/textures/wall.png"
[[objects]]
id = "projector"
[objects.spot_light]
[objects.projector]
image = "/textures/wall.png"
[[instances]]
id = "first"
prefab = "/prefabs/beam.rveprefab"
[[instances]]
id = "second"
prefab = "/prefabs/beam.rveprefab"
[[instances.overrides]]
target = "beam"
projector = { shape = "rect", image = "/textures/override.png" }
"#,
        )
        .unwrap();
        fs::write(
            assets.join("prefabs/beam.rveprefab"),
            "[[assets]]\npath = \"/textures/beam.png\"\n[[objects]]\nid = \"beam\"\n[objects.spot_light]\n[objects.projector]\nimage = \"/textures/beam.png\"\n",
        )
        .unwrap();
        // Картинка проектора и материала одна: сборка кладёт и исходный PNG, и сжатую карту Lit.
        let images = ["wall", "beam", "override"];
        for (index, name) in images.into_iter().enumerate() {
            let color = [40 + index as u8, 90, 200, 255];
            write_png(&assets.join(format!("textures/{name}.png")), 8, 4, color);
        }
        let project = prepare_project(root.path()).unwrap();
        let out = root.path().join("out");
        build_project_archives(&project, &out, BuildCompression::default(), None).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: out,
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        let packed = Assets::with_resources(resources.handle());
        let source = Assets::new(&assets);
        for name in images {
            let path = format!("/textures/{name}.png");
            assert_eq!(
                packed.load_texture(&path).unwrap(),
                source.load_texture(&path).unwrap()
            );
            assert_eq!(
                packed.lit_manifest(&path, usize::MAX).unwrap().is_some(),
                name == "wall",
                "{path}"
            );
        }
        resources.shutdown().unwrap();
    }

    #[test]
    fn projector_videos_are_packed_without_compression_and_read_in_parts() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-projector-video").unwrap();
        create_demo_like_project(root.path());
        let assets = root.path().join("Assets");
        fs::write(
            assets.join("scenes/main.rvescene"),
            r#"
[[assets]]
path = "/video/scene.mp4"
[[assets]]
path = "/video/override.MOV"
[[assets]]
path = "/prefabs/beam.rveprefab"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "projector"
[objects.spot_light]
[objects.projector]
video = "/video/scene.mp4"
[[instances]]
id = "first"
prefab = "/prefabs/beam.rveprefab"
[[instances]]
id = "second"
prefab = "/prefabs/beam.rveprefab"
[[instances.overrides]]
target = "beam"
projector = { video = "/video/override.MOV", loop = false }
"#,
        )
        .unwrap();
        fs::write(
            assets.join("prefabs/beam.rveprefab"),
            "[[assets]]\npath = \"/video/prefab.m4v\"\n[[objects]]\nid = \"beam\"\n[objects.spot_light]\n[objects.projector]\nvideo = \"/video/prefab.m4v\"\n",
        )
        .unwrap();
        // Больше двух блоков архива; содержимое легко сжимается, поэтому кодек виден.
        let bytes: Vec<u8> = (0..600_000).map(|index| (index / 1000) as u8).collect();
        fs::create_dir_all(assets.join("video")).unwrap();
        let videos = ["scene.mp4", "prefab.m4v", "override.MOV"];
        for (index, name) in videos.into_iter().enumerate() {
            let mut bytes = bytes.clone();
            bytes[0] = index as u8 + 1;
            fs::write(assets.join("video").join(name), bytes).unwrap();
        }
        let project = prepare_project(root.path()).unwrap();
        let out = root.path().join("out");
        build_project_archives(&project, &out, BuildCompression::default(), None).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: out.clone(),
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        let handle = resources.handle();
        for (index, name) in videos.into_iter().enumerate() {
            let path = VirtualPath::parse(&format!("/video/{name}")).unwrap();
            let archive = &project.assignments[&path];
            let packed = Archive::open_file(out.join(format!("{archive}.rvepak"))).unwrap();
            assert_eq!(packed.stat(&path).unwrap().codec, Codec::None, "{name}");
            let size = handle.stat(&path).unwrap().wait().unwrap().size;
            assert_eq!(size, bytes.len() as u64);
            let part = handle.read_range(&path, 250_000..530_000).unwrap();
            assert!(part.wait().unwrap() == bytes[250_000..530_000], "{name}");
            let head = handle.read_range(&path, 0..1).unwrap().wait().unwrap();
            assert_eq!(head, [index as u8 + 1]);
        }
        resources.shutdown().unwrap();
    }

    #[test]
    fn lit_scene_keeps_png_and_inherits_its_archive() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-lit-scene").unwrap();
        create_demo_like_project(root.path());
        let scene = root.path().join("Assets/scenes/main.rvescene");
        let source = fs::read_to_string(&scene).unwrap().replace(
            "[objects.mesh_renderer]",
            r#"[objects.mesh_renderer]
 texture = "/textures/main-only.png""#,
        );
        fs::write(&scene, source).unwrap();
        let project = prepare_project(root.path()).unwrap();
        let original = VirtualPath::parse("/textures/main-only.png").unwrap();
        let table =
            VirtualPath::parse(&engine_assets::lit::manifest_path(original.as_str())).unwrap();
        assert_eq!(project.assignments[&original], project.assignments[&table]);
        assert_eq!(
            fs::read(&project.files[&original]).unwrap(),
            fs::read(root.path().join("Assets/textures/main-only.png")).unwrap()
        );
        assert!(
            project
                .files
                .keys()
                .any(|p| p.as_str().starts_with("rve/lit/v1/scene-main/")
                    && p.as_str().ends_with(".ktx2"))
        );
    }

    #[test]
    fn distribution_archive_contains_ready_model_at_its_original_path() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-ready-model").unwrap();
        create_demo_like_project(project_root.path());
        let source_assets = Assets::new(project_root.path().join("Assets"));
        let expected = source_assets.load_model("/models/shared.fbx").unwrap();
        let expected_dependencies = source_assets
            .model_dependencies("/models/shared.fbx")
            .unwrap();
        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();

        let shared = Archive::open_file(archives_dir.join("shared.rvepak")).unwrap();
        let packed = shared
            .read_all(&VirtualPath::parse("/models/shared.fbx").unwrap())
            .unwrap();
        assert!(is_prebuilt_model(&packed));
        assert_eq!(
            registry.assets()[&VirtualPath::parse("/models/shared.fbx").unwrap()],
            "shared"
        );

        let mut resources = ResourceSystem::start(ResourceConfig {
            root: archives_dir,
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        let runtime_assets = Assets::with_resources(resources.handle());
        assert_eq!(
            runtime_assets.load_model("/models/shared.fbx").unwrap(),
            expected
        );
        assert_eq!(
            runtime_assets
                .model_dependencies("/models/shared.fbx")
                .unwrap(),
            expected_dependencies
        );
        resources.shutdown().unwrap();
    }

    #[test]
    fn gltf_model_is_packed_ready_with_external_png_and_without_source_files() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-gltf").unwrap();
        let assets = root.path().join("Assets");
        for folder in ["scenes", "models", "textures"] {
            fs::create_dir_all(assets.join(folder)).unwrap();
        }
        fs::write(
            root.path().join("project.rveproject"),
            "id = \"gltf-test\"\nname = \"glTF Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.path().join("bootstrap.rves"), "").unwrap();
        fs::write(
            assets.join("scenes/main.rvescene"),
            "[[assets]]\npath = \"/models/wall.gltf\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"wall\"\n[objects.mesh_renderer]\nmodel = \"/models/wall.gltf\"\n",
        )
        .unwrap();
        let positions = [0.0_f32, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
        let uvs = [0.0_f32, 1.0, 1.0, 1.0, 0.0, 0.0];
        let buffer: Vec<u8> = positions
            .iter()
            .chain(&uvs)
            .flat_map(|value| value.to_le_bytes())
            .collect();
        fs::write(assets.join("models/wall.bin"), buffer).unwrap();
        fs::write(
            assets.join("models/wall.jpg"),
            include_bytes!("../../../engine/engine-assets/tests/fixtures/gltf/gradient.jpg"),
        )
        .unwrap();
        write_png(&assets.join("textures/wall.png"), 2, 2, [90, 90, 90, 255]);
        let gltf = r#"{
            "asset": { "version": "2.0" },
            "scenes": [{ "nodes": [0] }],
            "nodes": [{ "mesh": 0 }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0, "TEXCOORD_0": 1 }, "material": 0 }] }],
            "materials": [{
                "pbrMetallicRoughness": { "baseColorTexture": { "index": 0 } },
                "emissiveTexture": { "index": 1 }
            }],
            "textures": [{ "source": 0 }, { "source": 1 }],
            "images": [{ "uri": "../textures/wall.png" }, { "uri": "wall.jpg" }],
            "accessors": [
                { "bufferView": 0, "componentType": 5126, "count": 3, "type": "VEC3", "min": [0, 0, 0], "max": [1, 1, 0] },
                { "bufferView": 1, "componentType": 5126, "count": 3, "type": "VEC2" }
            ],
            "bufferViews": [
                { "buffer": 0, "byteLength": 36 },
                { "buffer": 0, "byteOffset": 36, "byteLength": 24 }
            ],
            "buffers": [{ "uri": "wall.bin", "byteLength": 60 }]
        }"#;
        let model = assets.join("models/wall.gltf");
        fs::write(&model, gltf).unwrap();

        let expected = Assets::new(&assets)
            .load_model("/models/wall.gltf")
            .unwrap();
        let project = prepare_project(root.path()).unwrap();
        let out = root.path().join("out");
        let registry =
            build_project_archives(&project, &out, BuildCompression::default(), None).unwrap();
        let packed: Vec<_> = registry
            .assets()
            .keys()
            .map(|path| path.as_str())
            .filter(|path| path.starts_with("models/") || path.starts_with("textures/"))
            .collect();
        assert_eq!(packed, ["models/wall.gltf", "textures/wall.png"]);

        let mut resources = ResourceSystem::start(ResourceConfig {
            root: out,
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        let handle = resources.handle();
        let bytes = handle
            .read_all("/models/wall.gltf")
            .and_then(|request| request.wait())
            .unwrap();
        assert!(is_prebuilt_model(&bytes));
        assert_eq!(
            Assets::with_resources(handle.clone())
                .load_model("/models/wall.gltf")
                .unwrap(),
            expected
        );
        let player = Assets::with_resources(handle);
        assert!(
            player
                .lit_manifest("/textures/wall.png", 0)
                .unwrap()
                .is_none()
        );
        assert!(player.lit_manifest("/models/wall.gltf", 0).is_err());
        let table = player
            .lit_manifest("/models/wall.gltf", usize::MAX)
            .unwrap()
            .unwrap();
        assert_eq!(table.entries.len(), 2);
        let probes = std::cell::Cell::new(0);
        let stopped = player.lit_model("/models/wall.gltf", &table.entries, &|| {
            probes.set(probes.get() + 1);
            probes.get() > 2 + table.entries.len()
        });
        assert!(matches!(
            stopped,
            Err(engine_assets::AssetError::Cancelled { .. })
        ));
        assert!(
            player
                .lit_payload(&table.owner, &table.entries[0], 1)
                .is_err()
        );
        let cooked = player
            .lit_model("/models/wall.gltf", &table.entries, &|| false)
            .unwrap();
        assert!(cooked.textures.is_empty());
        for e in &table.entries {
            let t = player.lit_payload(&table.owner, e, usize::MAX).unwrap();
            assert_eq!(t.map(), e.map);
            let len = t.blocks().len();
            assert!(player.lit_payload(&table.owner, e, len).is_ok());
            assert!(player.lit_payload(&table.owner, e, len - 1).is_err());
        }
        resources.shutdown().unwrap();
        let manifest =
            VirtualPath::parse(&engine_assets::lit::manifest_path("models/wall.gltf")).unwrap();
        let cold = fs::read(&project.files[&manifest]).unwrap();
        let warm = prepare_project(root.path()).unwrap();
        assert_eq!(cold, fs::read(&warm.files[&manifest]).unwrap());
        write_png(&assets.join("textures/wall.png"), 1, 1, [218, 35, 85, 255]);
        let changed = prepare_project(root.path()).unwrap();
        assert_ne!(cold, fs::read(&changed.files[&manifest]).unwrap());
        let source = VirtualPath::parse("/models/wall.gltf").unwrap();
        assert_eq!(
            fs::read(&project.files[&source]).unwrap(),
            fs::read(&changed.files[&source]).unwrap()
        );
        assert_eq!(project.assignments[&source], project.assignments[&manifest]);

        fs::write(
            &model,
            gltf.replace("\"byteLength\": 60", "\"byteLength\": 61"),
        )
        .unwrap();
        let error = prepare_project(root.path()).err().unwrap();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("/models/wall.gltf"), "{error}");
    }

    #[test]
    fn distribution_archive_contains_prepared_audio_for_event_and_zone_at_original_paths() {
        const OGG: &[u8] =
            include_bytes!("../../../engine/engine-audio/tests/fixtures/tone_mono_22050.ogg");

        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-ready-audio").unwrap();
        let assets = project_root.path().join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("audio")).unwrap();
        fs::write(
            project_root.path().join("project.rveproject"),
            "id = \"audio-test\"\nname = \"Audio Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(project_root.path().join("bootstrap.rves"), "").unwrap();

        let scene = "[[assets]]\npath = \"/audio/wind.wav\"\n[[assets]]\npath = \"/audio/birds.rvesound\"\n[[assets]]\npath = \"/audio/source.rvesound\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/source.rvesound\"\n[[objects]]\nid = \"forest\"\n[objects.audio_zone]\nloop = \"/audio/wind.wav\"\nrules = [{ event = \"/audio/birds.rvesound\", per_minute = 2.0, burst = 1, height = 0.0 }]\n";
        fs::write(assets.join("scenes/main.rvescene"), scene).unwrap();
        let event = "root = { clip = { path = \"/audio/birds.ogg\" } }\n";
        fs::write(assets.join("audio/birds.rvesound"), event).unwrap();
        fs::write(assets.join("audio/source.rvesound"), event).unwrap();
        let wav = wav_mono_16(&[0, 8192, -4096, 16384]);
        fs::write(assets.join("audio/wind.wav"), &wav).unwrap();
        fs::write(assets.join("audio/birds.ogg"), OGG).unwrap();

        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-audio");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        let archive_name = &registry.assets()[&VirtualPath::parse("/audio/wind.wav").unwrap()];
        assert_eq!(archive_name, "scene-main");
        let archive =
            Archive::open_file(archives_dir.join(format!("{archive_name}.rvepak"))).unwrap();

        for (path, extension, source) in [
            ("/audio/wind.wav", "wav", wav.as_slice()),
            ("/audio/birds.ogg", "ogg", OGG),
        ] {
            let packed = archive
                .read_all(&VirtualPath::parse(path).unwrap())
                .unwrap();
            assert!(packed.starts_with(b"RVEAUDIO"), "{path}");
            let expected = decode_audio(extension, source, &AtomicBool::new(false)).unwrap();
            assert_eq!(prepared::decode(&packed).unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn one_audio_asset_cannot_be_assigned_to_two_scene_archives() {
        const OGG: &[u8] =
            include_bytes!("../../../engine/engine-audio/tests/fixtures/tone_mono_22050.ogg");

        let project_root =
            TempDir::create(&std::env::temp_dir(), "rve-build-audio-archives").unwrap();
        let assets = project_root.path().join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("audio")).unwrap();
        fs::write(
            project_root.path().join("project.rveproject"),
            "id = \"audio-test\"\nname = \"Audio Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/first.rvescene\"\n[[scenes]]\npath = \"/scenes/second.rvescene\"\n",
        )
        .unwrap();
        fs::write(project_root.path().join("bootstrap.rves"), "").unwrap();
        for (scene, archive) in [("first", "audio-one"), ("second", "audio-two")] {
            fs::write(
                assets.join(format!("scenes/{scene}.rvescene")),
                format!(
                    "[[assets]]\npath = \"/audio/shared.ogg\"\narchive = \"{archive}\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/shared.ogg\"\n"
                ),
            )
            .unwrap();
        }
        fs::write(assets.join("audio/shared.ogg"), OGG).unwrap();

        let error = prepare_project(project_root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let message = error.to_string();
        assert!(message.contains("/audio/shared.ogg"), "{message}");
        assert!(message.contains("audio-one"), "{message}");
        assert!(message.contains("audio-two"), "{message}");
        assert!(message.contains("/scenes/first.rvescene"), "{message}");
        assert!(message.contains("/scenes/second.rvescene"), "{message}");
    }

    #[test]
    fn build_rejects_chained_ogg_with_a_project_error() {
        const OGG: &[u8] =
            include_bytes!("../../../engine/engine-audio/tests/fixtures/tone_mono_22050.ogg");

        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-chained-ogg").unwrap();
        let assets = project_root.path().join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("audio")).unwrap();
        fs::write(
            project_root.path().join("project.rveproject"),
            "id = \"audio-test\"\nname = \"Audio Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(project_root.path().join("bootstrap.rves"), "").unwrap();
        fs::write(
            assets.join("scenes/main.rvescene"),
            "[[assets]]\npath = \"/audio/chained.ogg\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"forest\"\n[objects.audio_zone]\nloop = \"/audio/chained.ogg\"\n",
        )
        .unwrap();
        let serial = u32::from_le_bytes(OGG[14..18].try_into().unwrap()).wrapping_add(1);
        let second_stream = ogg_with_serial(OGG, serial);
        let mut chained = OGG.to_vec();
        chained.extend_from_slice(&second_stream);
        fs::write(assets.join("audio/chained.ogg"), chained).unwrap();

        let error = prepare_project(project_root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let message = error.to_string();
        assert!(message.contains("/audio/chained.ogg"), "{message}");
        assert!(
            message.contains("Ogg содержит несколько или цепочку логических потоков"),
            "{message}"
        );
    }

    #[test]
    fn build_rejects_ogg_with_more_than_two_channels() {
        const OGG: &[u8] =
            include_bytes!("../../../engine/engine-audio/tests/fixtures/tone_mono_22050.ogg");

        let project_root =
            TempDir::create(&std::env::temp_dir(), "rve-build-multichannel-ogg").unwrap();
        let assets = project_root.path().join("Assets");
        fs::create_dir_all(assets.join("scenes")).unwrap();
        fs::create_dir_all(assets.join("audio")).unwrap();
        fs::write(
            project_root.path().join("project.rveproject"),
            "id = \"audio-test\"\nname = \"Audio Test\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(project_root.path().join("bootstrap.rves"), "").unwrap();
        fs::write(
            assets.join("scenes/main.rvescene"),
            "[[assets]]\npath = \"/audio/multichannel.ogg\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"speaker\"\n[objects.audio_source]\nclip = \"/audio/multichannel.ogg\"\n",
        )
        .unwrap();
        fs::write(
            assets.join("audio/multichannel.ogg"),
            ogg_with_channels(OGG, 3),
        )
        .unwrap();

        let error = prepare_project(project_root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2);
        let message = error.to_string();
        assert!(message.contains("/audio/multichannel.ogg"), "{message}");
        assert!(
            message.contains("3 каналов; поддерживаются моно и стерео"),
            "{message}"
        );
    }

    /// Добавляет `[localization]` с таблицами `en` и `ru` в проект и пишет их файлы.
    fn attach_localization(project: &Path, ru: Option<&str>) {
        let settings = project.join("project.rveproject");
        let mut source = fs::read_to_string(&settings).unwrap();
        source.push_str("[localization]\ndefault_language = \"en\"\ntables = { en = \"/locales/en.toml\", ru = \"/locales/ru.toml\" }\n");
        fs::write(&settings, source).unwrap();
        let locales = project.join("Assets/locales");
        fs::create_dir_all(&locales).unwrap();
        fs::write(locales.join("en.toml"), "[menu]\nstart = \"Start\"\n").unwrap();
        if let Some(ru) = ru {
            fs::write(locales.join("ru.toml"), ru).unwrap();
        }
    }

    #[test]
    fn string_tables_are_validated_and_packed_into_base() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-strings").unwrap();
        create_demo_like_project(project_root.path());
        attach_localization(project_root.path(), Some("menu.start = \"Начать\"\n"));
        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        let assignments = file_assignments(&registry);
        assert_eq!(assignments["/locales/en.toml"], "base");
        assert_eq!(assignments["/locales/ru.toml"], "base");
        let base = Archive::open_file(archives_dir.join("base.rvepak")).unwrap();
        let settings = base
            .read_all(&VirtualPath::parse("/rve/project.toml").unwrap())
            .unwrap();
        assert!(
            String::from_utf8(settings)
                .unwrap()
                .contains("[localization]"),
            "релиз сохраняет секцию проекта"
        );
    }

    #[test]
    fn terrain_manifest_chunks_and_layer_png_are_packed_with_the_scene() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-terrain").unwrap();
        let expected_chunk = create_terrain_project(project_root.path());
        // Устаревший файл проекта не должен попасть в архив.
        let project_far = project_root
            .path()
            .join("Assets/terrain/island.chunks/far.rvetfar");
        fs::write(&project_far, b"stale").unwrap();
        let project_region = project_far.with_file_name("far/r_0_0.rvetfar");
        fs::create_dir_all(project_region.parent().unwrap()).unwrap();
        fs::write(&project_region, b"editor-only").unwrap();
        fs::write(project_root.path().join("Assets/terrain/island.rveterraingen"), "[base]\nkind = 'heightmap'\npath = '/heightmap.png'\nmin_height = 0\nmax_height = 10\n[geo]\npath = '/area.rvegeo'\n").unwrap();
        let area = project_root.path().join("Assets/area.rvegeo");
        fs::write(&area, b"editor-only area").unwrap();
        fs::write(
            project_root.path().join("Assets/heightmap.png"),
            b"editor-only heightmap",
        )
        .unwrap();
        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-terrain");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        let manifest_path = VirtualPath::parse("/terrain/island.rveterrain").unwrap();
        let chunk_path = VirtualPath::parse("/terrain/island.chunks/c_0_0.rvetchunk").unwrap();
        let texture_path = VirtualPath::parse("/textures/ground.png").unwrap();
        assert_eq!(registry.assets()[&manifest_path], "scene-main");
        assert_eq!(registry.assets()[&chunk_path], "scene-main");
        assert_eq!(registry.assets()[&texture_path], "scene-main");
        assert!(
            !registry
                .assets()
                .contains_key(&VirtualPath::parse("/terrain/island.rveterraingen").unwrap())
        );
        assert!(
            !registry
                .assets()
                .contains_key(&VirtualPath::parse("/heightmap.png").unwrap())
        );
        assert!(
            !registry
                .assets()
                .contains_key(&VirtualPath::parse("/area.rvegeo").unwrap())
        );
        fs::remove_file(area).unwrap();
        let project = prepare_project(project_root.path()).unwrap();
        let without_area = project_root.path().join("out-without-area");
        let rebuilt =
            build_project_archives(&project, &without_area, BuildCompression::default(), None)
                .unwrap();
        assert_eq!(rebuilt.assets(), registry.assets());

        let archive = Archive::open_file(archives_dir.join("scene-main.rvepak")).unwrap();
        assert_eq!(archive.stat(&chunk_path).unwrap().codec, Codec::None);
        assert!(!archive.read_all(&manifest_path).unwrap().is_empty());
        assert_eq!(archive.read_all(&chunk_path).unwrap(), expected_chunk);
        assert!(!archive.read_all(&texture_path).unwrap().is_empty());

        assert!(
            !registry
                .assets()
                .contains_key(&TerrainDesc::far_path(&manifest_path).unwrap())
        );
        let coord = ChunkCoord::new(0, 0);
        let region = FarRegionCoord::of(coord);
        let far_path = TerrainDesc::far_region_path(&manifest_path, region).unwrap();
        assert_eq!(registry.assets()[&far_path], "scene-main");
        assert_eq!(archive.stat(&far_path).unwrap().codec, Codec::None);
        let bytes = archive.read_all(&far_path).unwrap();
        let manifest = archive.read_all(&manifest_path).unwrap();
        let desc = TerrainDesc::from_toml(std::str::from_utf8(&manifest).unwrap()).unwrap();
        let coverage = TerrainCoverage::new(&desc).unwrap();
        let len = bytes.len() as u64;
        let prefix = coverage.region_prefix_range(region, len).unwrap();
        let far = coverage
            .decode_region_prefix(region, len, &bytes[..prefix.end as usize])
            .unwrap();
        let chunk = TerrainChunk::decode(&expected_chunk, coord).unwrap();
        assert_eq!(far.entries().len(), 1);
        let entry = far.entry(coord).unwrap();
        let record = far
            .decode_chunk(
                coord,
                &bytes[entry.range.start as usize..entry.range.end as usize],
            )
            .unwrap();
        assert_eq!(record.file_len(), expected_chunk.len() as u64);
        assert_eq!(*record.content_hash(), chunk.content_hash());
        assert_eq!(fs::read(&project_far).unwrap(), b"stale");

        // Без файла в проекте архив содержит те же дальние данные.
        assert_eq!(fs::read(&project_region).unwrap(), b"editor-only");
        fs::remove_file(&project_region).unwrap();
        fs::remove_file(&project_far).unwrap();
        let project = prepare_project(project_root.path()).unwrap();
        let without_far = project_root.path().join("out-without-far");
        build_project_archives(&project, &without_far, BuildCompression::default(), None).unwrap();
        let rebuilt = Archive::open_file(without_far.join("scene-main.rvepak")).unwrap();
        assert_eq!(
            rebuilt.read_all(&far_path).unwrap(),
            archive.read_all(&far_path).unwrap()
        );
    }

    fn attach_foliage(root: &Path) {
        let path = root.join("Assets/terrain/island.rveterrain");
        let mut desc = TerrainDesc::from_toml(&fs::read_to_string(&path).unwrap()).unwrap();
        let mut card = engine_terrain::TerrainFoliageType::new(0, "Grass");
        card.kind = Some(engine_terrain::TerrainFoliageKind::Card);
        card.texture = Some("/textures/grass.png".into());
        let mut mesh = engine_terrain::TerrainFoliageType::new(1, "Rock");
        mesh.kind = Some(engine_terrain::TerrainFoliageKind::Mesh);
        mesh.model = Some("/rock.fbx".into());
        mesh.materials = vec!["/rock.rvemat".into()];
        desc.foliage_types = vec![card, mesh];
        fs::write(path, desc.to_toml().unwrap()).unwrap();
        write_png(&root.join("Assets/textures/grass.png"), 2, 2, [255; 4]);
        write_fixture_fbx(&root.join("Assets/rock.fbx"), None);
        write_png(&root.join("Assets/textures/rock.png"), 2, 2, [128; 4]);
        fs::write(
            root.join("Assets/rock.rvemat"),
            "[properties]\nbase_color_texture = \"/textures/rock.png\"\n",
        )
        .unwrap();
    }

    #[test]
    fn terrain_foliage_dependencies_are_packed() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-foliage-pack").unwrap();
        create_terrain_project(root.path());
        attach_foliage(root.path());
        let project = prepare_project(root.path()).unwrap();
        let output = root.path().join("out");
        let registry =
            build_project_archives(&project, &output, BuildCompression::default(), None).unwrap();
        let archive = Archive::open_file(output.join("scene-main.rvepak")).unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: output.clone(),
            source_mode: SourceMode::Registry,
            ..Default::default()
        })
        .unwrap();
        let assets = Assets::with_resources(resources.handle());
        let source = "/terrain/island.rveterrain";
        assert!(assets.lit_manifest(source, 2).is_err());
        let table = assets.lit_manifest(source, 3).unwrap().unwrap();
        let meta = table.terrain.unwrap();
        assert_eq!(meta.size, [2, 2]);
        assert!(meta.bc5 && !meta.layers[0].1);
        assert_eq!(table.owner, "scene-main");
        for e in &table.entries {
            let tex = assets.lit_payload(&table.owner, e, usize::MAX).unwrap();
            assert_eq!(tex.levels().count(), 2);
            assert!(assets.lit_payload("wrong-owner", e, usize::MAX).is_err());
        }
        let card = assets
            .lit_manifest("/textures/grass.png", 1)
            .unwrap()
            .unwrap();
        assert_eq!(card.entries[0].map, engine_assets::lit::LitMap::Base);
        resources.shutdown().unwrap();
        let check = crate::project::prepare_project_for_check(root.path()).unwrap();
        assert_eq!(check.assignments, project.assignments);
        let server = crate::project::prepare_project_for_server_build(root.path()).unwrap();
        assert!(
            !server
                .assignments
                .keys()
                .any(|p| p.as_str().starts_with("rve/lit/"))
        );
        for path in [
            "/textures/grass.png",
            "/rock.fbx",
            "/rock.rvemat",
            "/textures/rock.png",
        ] {
            let path = VirtualPath::parse(path).unwrap();
            assert_eq!(registry.assets()[&path], "scene-main");
            assert!(
                !archive.read_all(&path).unwrap().is_empty() || path.as_str().ends_with("rvemat")
            );
        }
    }

    #[test]
    fn terrain_foliage_trees_are_packed_with_their_textures() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-foliage-tree").unwrap();
        create_terrain_project(root.path());
        let assets = root.path().join("Assets");
        let manifest = assets.join("terrain/island.rveterrain");
        let source = fs::read_to_string(&manifest).unwrap();
        let attach = |model: &str| {
            let mut desc = TerrainDesc::from_toml(&source).unwrap();
            let mut tree = engine_terrain::TerrainFoliageType::new(0, "Oak");
            tree.kind = Some(engine_terrain::TerrainFoliageKind::Mesh);
            tree.model = Some(model.into());
            desc.foliage_types = vec![tree];
            fs::write(&manifest, desc.to_toml().unwrap()).unwrap();
        };
        attach("/oak.obj");
        let error = prepare_project(root.path()).unwrap_err().to_string();
        for expected in [
            "/terrain/island.rveterrain",
            "/oak.obj",
            ".fbx",
            ".gltf",
            ".glb",
            ".rvetree",
        ] {
            assert!(error.contains(expected), "{expected}: {error}");
        }

        attach("/oak.rvetree");
        fs::write(
            assets.join("oak.rvetree"),
            "version = 1\nstyle = 'ps1'\n[leaves]\ntexture = '/leaf.png'",
        )
        .unwrap();
        let error = prepare_project(root.path()).unwrap_err();
        assert_eq!(error.exit_code(), 2, "{error}");
        assert!(error.to_string().contains("leaf.png"), "{error}");

        write_png(&assets.join("leaf.png"), 2, 2, [90, 140, 10, 255]);
        let project = prepare_project(root.path()).unwrap();
        let output = root.path().join("out");
        let registry =
            build_project_archives(&project, &output, BuildCompression::default(), None).unwrap();
        for path in ["/oak.rvetree", "/leaf.png"] {
            assert_eq!(
                registry.assets()[&VirtualPath::parse(path).unwrap()],
                "scene-main"
            );
        }
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: output,
            source_mode: SourceMode::Registry,
            ..ResourceConfig::default()
        })
        .unwrap();
        assert_eq!(
            Assets::with_resources(resources.handle())
                .load_model("/oak.rvetree")
                .unwrap(),
            Assets::new(&assets).load_model("/oak.rvetree").unwrap()
        );
        resources.shutdown().unwrap();
    }

    #[test]
    fn terrain_foliage_rejects_missing_and_corrupt_dependencies() {
        for path in ["textures/grass.png", "rock.fbx", "rock.rvemat"] {
            for corrupt in [false, true] {
                let root = TempDir::create(&std::env::temp_dir(), "rve-foliage-invalid").unwrap();
                create_terrain_project(root.path());
                attach_foliage(root.path());
                let file = root.path().join("Assets").join(path);
                if corrupt {
                    fs::write(file, "invalid data").unwrap();
                } else {
                    fs::remove_file(file).unwrap();
                }
                let error = prepare_project(root.path()).unwrap_err();
                assert_eq!(error.exit_code(), 2, "{error}");
                assert!(error.to_string().contains(path), "{error}");
            }
        }
    }

    #[test]
    fn rejects_missing_or_invalid_string_table() {
        for (name, ru) in [("missing", None), ("invalid", Some("menu.start = 1\n"))] {
            let project_root =
                TempDir::create(&std::env::temp_dir(), &format!("rve-build-strings-{name}"))
                    .unwrap();
            create_demo_like_project(project_root.path());
            attach_localization(project_root.path(), ru);
            let error = prepare_project(project_root.path()).unwrap_err();
            assert_eq!(error.exit_code(), 2, "{name}: {error}");
            assert!(
                error.to_string().contains("/locales/ru.toml"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn rejects_invalid_camera_settings_during_project_preparation() {
        let project_root =
            TempDir::create(&std::env::temp_dir(), "rve-build-camera-settings").unwrap();
        create_demo_like_project(project_root.path());
        fs::write(
            project_root
                .path()
                .join("Assets/cameras/shared.camerasettings"),
            "[projection]\nfov_deg = 180.0\n",
        )
        .unwrap();
        let error = prepare_project(project_root.path()).unwrap_err();
        assert!(error.to_string().contains("/cameras/shared.camerasettings"));
        assert!(error.to_string().contains("0 и 180"));
    }

    /// Записывает `/cameras/post.postprocess` и подключает его к камере главной сцены.
    fn attach_post_process(project: &Path, post: &str) {
        let assets = project.join("Assets");
        fs::write(assets.join("cameras/post.postprocess"), post).unwrap();
        let scene = assets.join("scenes/main.rvescene");
        let source = fs::read_to_string(&scene).unwrap();
        let patched = source
            .replacen(
                "[[assets]]\npath = \"/cameras/shared.camerasettings\"",
                "[[assets]]\npath = \"/cameras/shared.camerasettings\"\n[[assets]]\npath = \"/cameras/post.postprocess\"",
                1,
            )
            .replacen(
                "settings = \"/cameras/shared.camerasettings\"",
                "settings = \"/cameras/shared.camerasettings\"\npost_process = \"/cameras/post.postprocess\"",
                1,
            );
        assert_ne!(
            patched, source,
            "fixture scene must reference the post process file"
        );
        fs::write(&scene, patched).unwrap();
    }

    const LUT_POST: &str = "[color_grading]\nenabled = true\nlut = \"/luts/film.cube\"\n";

    #[test]
    fn packs_the_color_lut_of_a_postprocess_with_its_owner() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-lut").unwrap();
        create_demo_like_project(project_root.path());
        attach_post_process(project_root.path(), LUT_POST);
        let luts = project_root.path().join("Assets/luts");
        fs::create_dir_all(&luts).unwrap();
        fs::write(
            luts.join("film.cube"),
            "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n",
        )
        .unwrap();
        fs::write(luts.join("unused.cube"), "LUT_3D_SIZE 2\n").unwrap();
        let project = prepare_project(project_root.path()).unwrap();
        let archives_dir = project_root.path().join("out-assets");
        let registry =
            build_project_archives(&project, &archives_dir, BuildCompression::default(), None)
                .unwrap();
        let assignments = file_assignments(&registry);
        assert_eq!(
            assignments["/luts/film.cube"],
            assignments["/cameras/post.postprocess"]
        );
        assert!(!assignments.contains_key("/luts/unused.cube"));
    }

    #[test]
    fn rejects_missing_or_invalid_color_lut_during_project_preparation() {
        for (name, contents) in [("missing", None), ("invalid", Some("LUT_1D_SIZE 2\n"))] {
            let project_root =
                TempDir::create(&std::env::temp_dir(), &format!("rve-build-lut-{name}")).unwrap();
            create_demo_like_project(project_root.path());
            attach_post_process(project_root.path(), LUT_POST);
            if let Some(contents) = contents {
                let luts = project_root.path().join("Assets/luts");
                fs::create_dir_all(&luts).unwrap();
                fs::write(luts.join("film.cube"), contents).unwrap();
            }
            let error = prepare_project(project_root.path()).unwrap_err();
            assert!(
                error.to_string().contains("/luts/film.cube"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn rejects_invalid_postprocess_during_project_preparation() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-postprocess").unwrap();
        create_demo_like_project(project_root.path());
        attach_post_process(
            project_root.path(),
            "[bloom]\nenabled = true\nintensity = -1.0\n",
        );
        let error = prepare_project(project_root.path()).unwrap_err();
        assert!(
            error.to_string().contains("/cameras/post.postprocess"),
            "{error}"
        );
        assert!(error.to_string().contains("intensity"), "{error}");
    }
    #[test]
    fn compression_profile_sets_the_codec_of_every_packed_file() {
        for codec in [Codec::None, Codec::Lz4, Codec::Zstd] {
            let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-codec").unwrap();
            create_demo_like_project(project_root.path());
            let project = prepare_project(project_root.path()).unwrap();
            let archives_dir = project_root.path().join("out-assets");
            let compression = BuildCompression {
                codec,
                ..BuildCompression::default()
            };
            build_project_archives(&project, &archives_dir, compression, None).unwrap();

            for (archive, path) in [
                ("base", "/rve/project.toml"),
                ("base", "/icons/app.png"),
                ("shared", "/textures/shared.png"),
                ("scene-main", "/textures/main-only.png"),
            ] {
                let packed =
                    Archive::open_file(archives_dir.join(format!("{archive}.rvepak"))).unwrap();
                let stat = packed.stat(&VirtualPath::parse(path).unwrap()).unwrap();
                assert_eq!(stat.codec, codec, "{archive}: {path}");
            }
        }
    }

    fn read_archives(directory: &Path) -> BTreeMap<String, Vec<u8>> {
        fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, fs::read(path).unwrap())
            })
            .collect()
    }

    #[test]
    fn repeated_build_takes_every_block_from_the_project_cache() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-pak-cache").unwrap();
        create_demo_like_project(project_root.path());
        let project = prepare_project(project_root.path()).unwrap();
        let cache_dir = super::pak_cache_dir(&project.project_dir);
        assert!(cache_dir.starts_with(project.project_dir.join(".rve")));

        let uncached_dir = project_root.path().join("out-uncached");
        build_project_archives(&project, &uncached_dir, BuildCompression::default(), None).unwrap();
        let mut outputs = Vec::new();
        for build in 0..2 {
            let mut cache = super::open_pak_cache(&project.project_dir).unwrap();
            let archives_dir = project_root.path().join(format!("out-{build}"));
            build_project_archives(
                &project,
                &archives_dir,
                BuildCompression::default(),
                Some(&mut cache),
            )
            .unwrap();
            validate_staged_archives(&archives_dir).unwrap();
            outputs.push((read_archives(&archives_dir), cache.stats()));
        }
        let uncached = read_archives(&uncached_dir);
        let (cold, cold_stats) = &outputs[0];
        let (warm, warm_stats) = &outputs[1];
        assert!(cold_stats.misses > 0);
        assert_eq!(warm_stats.misses, 0, "{warm_stats:?}");
        assert_eq!(warm_stats.hits, cold_stats.misses + cold_stats.hits);
        assert_eq!(cold, &uncached);
        assert_eq!(warm, &uncached);
    }

    #[test]
    fn unavailable_project_cache_falls_back_to_an_uncached_build() {
        let project_root = TempDir::create(&std::env::temp_dir(), "rve-build-pak-cache").unwrap();
        fs::create_dir_all(project_root.path().join(".rve")).unwrap();
        fs::write(
            super::pak_cache_dir(project_root.path()),
            b"not a directory",
        )
        .unwrap();
        assert!(super::open_pak_cache(project_root.path()).is_none());
    }
}

#[cfg(test)]
mod screen_shader_asset_tests {
    use super::tests::create_demo_like_project;
    use super::*;
    use crate::project::prepare_project;

    /// Добавляет `.glsl` в `[[assets]]` демо-сцены и создаёт файл с заданным текстом.
    fn declare_screen_shader(project_root: &Path, path: &str, source: &str) {
        let assets = project_root.join("Assets");
        let file = assets.join(path.trim_start_matches('/'));
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, source).unwrap();
        let scene = assets.join("scenes/main.rvescene");
        let text = fs::read_to_string(&scene).unwrap();
        let patched = text.replacen(
            "[[assets]]",
            &format!("[[assets]]\npath = \"{path}\"\n[[assets]]"),
            1,
        );
        assert_ne!(patched, text);
        fs::write(&scene, patched).unwrap();
    }

    #[test]
    fn valid_screen_shader_passes_project_preparation_and_invalid_one_names_its_file() {
        let good_root = TempDir::create(&std::env::temp_dir(), "rve-build-glsl-good").unwrap();
        create_demo_like_project(good_root.path());
        declare_screen_shader(
            good_root.path(),
            "/fx/identity.glsl",
            "vec3 rve_shade(vec2 uv) { return rve_sample(uv).rgb; }\n",
        );
        prepare_project(good_root.path()).expect("корректный экранный шейдер собирается");

        let bad_root = TempDir::create(&std::env::temp_dir(), "rve-build-glsl-bad").unwrap();
        create_demo_like_project(bad_root.path());
        declare_screen_shader(
            bad_root.path(),
            "/fx/bad.glsl",
            "vec3 rve_shade(vec2 uv) {\n    return rve_sample(uv).rgb\n}\n",
        );
        let error = prepare_project(bad_root.path()).unwrap_err();
        assert!(error.to_string().contains("/fx/bad.glsl"), "{error}");
        assert!(error.to_string().contains("строка"), "{error}");
    }
}

#[cfg(test)]
mod prefab_list_tests {
    use super::build_project_archives;
    use crate::project::prepare_project;
    use crate::temporary::TempDir;
    use engine_files::VirtualPath;
    use engine_pak::{Archive, BuildCompression};
    use engine_project::PrefabCatalogFile;
    use std::fs;
    use std::path::Path;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join("Assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// Проект с одной сценой без экземпляров, префабом `/prefabs/tower.rveprefab` и
    /// необязательным `prefabs.rveprefabs`.
    fn project(root: &Path, list: Option<&str>) {
        fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        fs::write(root.join("bootstrap.rves"), "").unwrap();
        if let Some(list) = list {
            fs::write(root.join("prefabs.rveprefabs"), list).unwrap();
        }
        write(
            root,
            "scenes/main.rvescene",
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        );
        write(root, "textures/tower.png", "texture");
        write(
            root,
            "prefabs/tower.rveprefab",
            "[[assets]]\npath = \"/textures/tower.png\"\n[[objects]]\nid = \"tower\"\n",
        );
    }

    fn base_text(archives_dir: &Path, path: &str) -> String {
        let base = Archive::open_file(archives_dir.join("base.rvepak")).unwrap();
        let bytes = base.read_all(&VirtualPath::parse(path).unwrap()).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn release_base_carries_the_prefab_list_and_its_archive_is_in_the_set() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab-list").unwrap();
        project(
            root.path(),
            Some(
                "[[prefabs]]\npath = \"/prefabs/tower.rveprefab\"\narchive = \"towers\"\nmax_instances = 3\n",
            ),
        );
        let build = prepare_project(root.path()).unwrap();
        let archives_dir = root.path().join("out-assets");
        let registry =
            build_project_archives(&build, &archives_dir, BuildCompression::default(), None)
                .unwrap();

        let text = base_text(&archives_dir, "/rve/prefabs.toml");
        assert_eq!(PrefabCatalogFile::parse(&text).unwrap(), build.prefabs);
        assert!(registry.archives().iter().any(|name| name == "towers"));
        assert!(archives_dir.join("towers.rvepak").is_file());
    }

    #[test]
    fn release_base_carries_an_empty_prefab_list_when_the_project_has_no_file() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab-list").unwrap();
        project(root.path(), None);
        let build = prepare_project(root.path()).unwrap();
        let archives_dir = root.path().join("out-assets");
        build_project_archives(&build, &archives_dir, BuildCompression::default(), None).unwrap();

        let text = base_text(&archives_dir, "/rve/prefabs.toml");
        assert!(PrefabCatalogFile::parse(&text).unwrap().prefabs.is_empty());
    }

    #[test]
    fn rejects_assets_at_the_reserved_prefab_list_path() {
        let root = TempDir::create(&std::env::temp_dir(), "rve-build-prefab-list").unwrap();
        project(root.path(), None);
        write(root.path(), "rve/prefabs.toml", "prefabs = []\n");
        fs::write(
            root.path().join("Assets/scenes/main.rvescene"),
            "[[assets]]\npath = \"/rve/prefabs.toml\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let build = prepare_project(root.path()).unwrap();
        let error = build_project_archives(
            &build,
            &root.path().join("out-assets"),
            BuildCompression::default(),
            None,
        )
        .unwrap_err();
        assert_eq!(error.exit_code(), 2);
        assert!(error.to_string().contains("/rve/prefabs.toml"), "{error}");
    }
    #[test]
    fn generated_demo_packs_runtime_terrain_without_generator_settings() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/demo-game");
        let output = TempDir::create(&std::env::temp_dir(), "rve-generated-demo-pak").unwrap();
        // All generated data stays inside the fixture even when the example is read-only.
        let copy = output.path().join("project");
        crate::sdk::copy_directory(&root.join("Assets"), &copy.join("Assets")).unwrap();
        for file in ["project.rveproject", "bootstrap.rves", "prefabs.rveprefabs"] {
            fs::copy(root.join(file), copy.join(file)).unwrap();
        }
        let project = prepare_project(&copy).unwrap();
        let registry = build_project_archives(
            &project,
            &output.path().join("archives"),
            BuildCompression::default(),
            None,
        )
        .unwrap();
        for path in [
            "/terrain/generated.rveterrain",
            "/terrain/generated.chunks/c_0_0.rvetchunk",
            "/terrain/generated.layers/rock.png",
        ] {
            assert!(
                registry
                    .assets()
                    .contains_key(&VirtualPath::parse(path).unwrap()),
                "{path}"
            );
        }
        assert!(
            !registry
                .assets()
                .contains_key(&VirtualPath::parse("/terrain/generated.rveterraingen").unwrap())
        );
    }
}
