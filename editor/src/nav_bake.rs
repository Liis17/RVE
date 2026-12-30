//! Background bake of the open scene's navigation mesh and its loading for embedded Play.

use crate::console::LogLevel;
use crate::scene_edit::EditorScene;
use crate::state::EditorState;
use crate::terrain_edit::{EditorTerrains, TerrainData, TerrainRegistryId};
use engine_assets::Assets;
use engine_nav::NavMap;
use engine_nav_scene::NavInputs;
use engine_physics::ModelGeometry;
use engine_resources::ResourceHandle;
use engine_scene::World;
use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc};
use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};

#[derive(Clone, Debug, Default, PartialEq)]
pub enum NavBakeStatus {
    #[default]
    Idle,
    Running,
    /// Number of polygons in the written mesh.
    Succeeded(usize),
    Cancelled,
    Failed(String),
}

/// Everything the worker needs: later scene edits do not change a running bake.
struct Request {
    file: PathBuf,
    world: World,
    assets: Assets,
    terrains: Snapshot,
    version: Version,
}

struct Worker {
    cancelled: Arc<AtomicBool>,
    receiver: Receiver<Result<Prepared, String>>,
}

impl Drop for Worker {
    /// A dropped worker stops without writing its result.
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct NavBake {
    worker: Option<Worker>,
    status: NavBakeStatus,
}

impl NavBake {
    pub fn status(&self) -> &NavBakeStatus {
        &self.status
    }

    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    pub fn cancel(&mut self) {
        if self.worker.take().is_some() {
            self.status = NavBakeStatus::Cancelled;
        }
    }

    /// The scene or project is being replaced.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Takes the result of a finished bake; returns a message for the console.
    pub fn poll(&mut self, scene: Option<&EditorScene>) -> Option<(LogLevel, String)> {
        let result = match self.worker.as_ref()?.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the bake worker panicked".to_owned()),
        };
        self.worker = None;
        Some(match result.and_then(|prepared| prepared.publish(scene)) {
            Ok(polygons) => {
                self.status = NavBakeStatus::Succeeded(polygons);
                (
                    LogLevel::Info,
                    format!("Navigation mesh baked: {polygons} polygons"),
                )
            }
            Err(error) => {
                let message = format!("Navigation bake failed: {error}");
                self.status = NavBakeStatus::Failed(error);
                (LogLevel::Error, message)
            }
        })
    }

    fn start(&mut self, request: Request) -> Result<(), String> {
        let cancelled = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::channel();
        let flag = Arc::clone(&cancelled);
        std::thread::Builder::new()
            .name("rve-nav-bake".to_owned())
            .spawn(move || {
                let _ = sender.send(run(&request, &flag));
            })
            .map_err(|error| format!("could not start the navigation bake: {error}"))?;
        self.worker = Some(Worker {
            cancelled,
            receiver,
        });
        self.status = NavBakeStatus::Running;
        Ok(())
    }
}

/// Starts a bake of the open scene as it is in the editor, including unsaved edits.
pub fn start(state: &mut EditorState) -> Result<(), String> {
    if state.is_playing() || state.pending_play {
        return Err("stop Play before baking navigation".to_owned());
    }
    if state.nav_bake.is_running() {
        return Err("a navigation bake is already running".to_owned());
    }
    let request = prepare(state)?;
    state.nav_bake.start(request)
}

fn prepare(state: &EditorState) -> Result<Request, String> {
    let project = state
        .project
        .as_ref()
        .ok_or("open a project before baking navigation")?;
    let scene = state
        .scene
        .as_ref()
        .ok_or("open a scene before baking navigation")?;
    if scene.document().navigation.is_none() {
        return Err("the scene has no navigation settings".to_owned());
    }
    let path = scene
        .path()
        .ok_or("save the scene before baking navigation")?;
    let file = project
        .assets_dir
        .resolve(path.as_str())
        .map_err(|error| error.to_string())?;
    let file = engine_nav_scene::sidecar_path(&file)
        .ok_or("navigation baking requires a .rvescene file")?;
    let world = World::from_document(scene.view()).map_err(|error| error.to_string())?;
    let terrains = engine_nav_scene::collider_terrains(&world)
        .into_iter()
        .map(|path| {
            let terrain = scene
                .terrains()
                .by_path(&path)
                .ok_or_else(|| format!("terrain {path:?} is not loaded in the editor"))?
                .data()
                .clone();
            Ok((path, terrain))
        })
        .collect::<Result<_, String>>()?;
    Ok(Request {
        file,
        world,
        assets: project.assets.clone(),
        terrains: Snapshot(terrains),
        version: Version::capture(scene),
    })
}

#[derive(PartialEq, Eq, Debug, Clone)]
struct Version(TerrainRegistryId, u64, Option<String>, Vec<(u64, u64)>);
impl Version {
    fn capture(scene: &EditorScene) -> Self {
        Self(
            scene.terrains().registry_id,
            scene.revision(),
            scene.path().map(|p| p.as_str().to_owned()),
            scene
                .terrains()
                .iter()
                .map(|t| (t.slot(), t.revision()))
                .collect(),
        )
    }
}
struct Snapshot(BTreeMap<String, TerrainData>);
impl engine_nav_scene::TerrainSource for Snapshot {
    fn description(&self, path: &str) -> Option<&TerrainDesc> {
        Some(self.0.get(path)?.desc())
    }
    fn read(
        &self,
        path: &str,
        coord: ChunkCoord,
    ) -> Result<TerrainChunk, engine_nav_scene::TerrainReadError> {
        use engine_nav_scene::TerrainReadError;
        let data = self
            .0
            .get(path)
            .ok_or_else(|| TerrainReadError::Input(path.to_owned()))?;
        data.read(coord)
            .map(Arc::unwrap_or_clone)
            .map_err(TerrainReadError::Io)
    }
}

fn input_hash<'a>(
    world: &World,
    models: &[ModelGeometry],
    data: impl Fn(&str) -> Option<&'a TerrainData>,
    cancelled: &dyn Fn() -> bool,
) -> Result<[u8; 32], String> {
    let mut digests = BTreeMap::new();
    for path in engine_nav_scene::collider_terrains(world) {
        let t =
            data(&path).ok_or_else(|| format!("terrain {path:?} is not loaded in the editor"))?;
        if let Some(p) = t.pages() {
            let mut hashes = Vec::with_capacity(p.desc().chunks.len());
            for &c in &p.desc().chunks {
                if cancelled() {
                    return Err("cancelled".into());
                }
                hashes.push((c, p.heights_hash(c)?));
            }
            hashes.sort_unstable_by_key(|(c, _)| *c);
            digests.insert(
                path,
                engine_nav_scene::terrain_hash(
                    p.desc().cell_size,
                    p.desc().height_step,
                    hashes.into_iter(),
                ),
            );
        }
    }
    engine_nav_scene::input_hash_with_digests(
        NavInputs {
            world,
            models,
            terrain: &|path| Some(data(path)?.full()?.as_ref()),
        },
        &|path| digests.get(path).copied(),
    )
    .map_err(|e| e.to_string())
}

// Only the main thread may publish, after comparing the edited document again.
#[derive(Debug)]
struct Prepared {
    file: PathBuf,
    temp: PathBuf,
    version: Version,
    assets_root: PathBuf,
    model_sources: BTreeMap<String, blake3::Hash>,
    polygons: usize,
}
impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.temp.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}
impl Prepared {
    fn publish(mut self, scene: Option<&EditorScene>) -> Result<usize, String> {
        if scene.is_none_or(|s| Version::capture(s) != self.version) {
            return Err("scene changed during navigation bake".into());
        }
        // Watcher events may still be in flight. Check the actual files
        // read by collider models, including external glTF buffers.
        for (source, expected) in &self.model_sources {
            let path = crate::assets_fs::checked_target(
                &self.assets_root,
                source.trim_start_matches('/'),
            )?;
            let mut hash = blake3::Hasher::new();
            let file = std::fs::File::open(path).map_err(|e| format!("{source}: {e}"))?;
            hash.update_reader(file)
                .map_err(|e| format!("{source}: {e}"))?;
            if hash.finalize() != *expected {
                return Err(format!(
                    "{source}: collider input changed during navigation bake"
                ));
            }
        }
        std::fs::rename(&self.temp, &self.file)
            .map_err(|e| format!("{}: {e}", self.file.display()))?;
        self.temp.clear();
        Ok(self.polygons)
    }
}
fn run(request: &Request, cancel: &AtomicBool) -> Result<Prepared, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let cancelled = || cancel.load(Ordering::Relaxed);
    if cancelled() {
        return Err("cancelled".into());
    }
    let mut models = Vec::new();
    let mut model_sources = BTreeMap::new();
    for path in engine_nav_scene::collider_models(&request.world) {
        let (model, hashes) = request
            .assets
            .load_model_with_hashes(&path, cancel)
            .map_err(|e| format!("{path}: {e}"))?;
        for (source, hash) in hashes {
            if model_sources
                .insert(source.clone(), hash)
                .is_some_and(|old| old != hash)
            {
                return Err(format!(
                    "{source}: collider input changed during navigation bake"
                ));
            }
        }
        models.push(crate::play::geometry_from_model(&path, &model));
    }
    let hash = input_hash(
        &request.world,
        &models,
        |p| request.terrains.0.get(p),
        &cancelled,
    )?;
    let temp = request.file.with_file_name(format!(
        ".nav-{}-{}{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        crate::scene_edit::ATOMIC_TEMP_SUFFIX
    ));
    let file = std::fs::File::create_new(&temp).map_err(|e| format!("{}: {e}", temp.display()))?;
    let mut prepared = Prepared {
        file: request.file.clone(),
        temp,
        version: request.version.clone(),
        assets_root: request.assets.root().to_owned(),
        model_sources,
        polygons: 0,
    };
    let mut output = BufWriter::new(file);
    let summary = engine_nav_scene::bake_streamed(
        &request.world,
        &models,
        &request.terrains,
        hash,
        &mut output,
        &cancelled,
    )
    .map_err(|error| match error {
        engine_nav_scene::NavSceneError::Bake(engine_nav::BakeError::IndexTooLarge) => format!(
            "{error} (navigation index limit: 64 MiB, cell_size={} m)",
            request.world.navigation().unwrap().cell_size
        ),
        _ => error.to_string(),
    })?;
    output.flush().map_err(|e| e.to_string())?;
    if cancelled() {
        return Err("cancelled".into());
    }
    prepared.polygons = summary.polygons;
    Ok(prepared)
}

/// Loads the mesh next to the scene for embedded Play. `Err` is a warning: Play runs without
/// path queries.
pub fn load_for_play(
    resources: &ResourceHandle,
    scene_path: Option<&str>,
    world: &World,
    models: &[ModelGeometry],
    terrains: &EditorTerrains,
) -> Result<Option<Arc<NavMap>>, String> {
    if world.navigation().is_none() {
        return Ok(None);
    }
    let load = || -> Result<NavMap, String> {
        let scene = scene_path.ok_or("the scene is not saved")?;
        let file = engine_nav_scene::sidecar_path(Path::new(scene.trim_start_matches('/')))
            .ok_or("not a .rvescene file")?;
        let hash = input_hash(
            world,
            models,
            |p| Some(terrains.by_path(p)?.data()),
            &|| false,
        )?;
        engine_nav_scene::open_resource(resources, &file.to_string_lossy(), Some(hash))
            .map_err(|error| error.to_string())
    };
    load()
        .map(|map| Some(Arc::new(map)))
        .map_err(|error| format!("[navigation] {error}; bake navigation to use path queries"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::OpenProject;
    use crate::scene_edit::EditorScene;
    use engine_files::VirtualPath;
    use std::sync::atomic::AtomicU64;

    const SCENE: &str = "[navigation]\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"floor\"\n[objects.collider]\nshape = \"box\"\nhalf_extents = [4.0, 0.5, 4.0]\n";

    fn state(scene: &str) -> (PathBuf, EditorState) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "rve-editor-nav-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(root.join("Assets/scenes")).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id = \"game\"\nname = \"Game\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/main.rvescene\"\n",
        )
        .unwrap();
        std::fs::write(root.join("Assets/scenes/main.rvescene"), scene).unwrap();
        let project = OpenProject::open(&root).unwrap();
        let scene = EditorScene::parse(
            VirtualPath::parse("scenes/main.rvescene").unwrap(),
            scene,
            project.prefab_loader(),
        )
        .unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(project);
        state.scene = Some(scene);
        (root, state)
    }

    fn play_map(state: &EditorState) -> Result<Option<Arc<NavMap>>, String> {
        let scene = state.scene.as_ref().unwrap();
        load_for_play(
            &state.project.as_ref().unwrap().resource_handle(),
            scene.path().map(VirtualPath::as_str),
            &World::from_document(scene.view()).unwrap(),
            &[],
            scene.terrains(),
        )
    }

    #[test]
    fn the_baked_file_serves_play_until_the_scene_changes() {
        let (root, mut state) = state(SCENE);
        let missing = play_map(&state).err().unwrap();
        assert!(missing.contains("bake navigation"), "{missing}");

        let request = prepare(&state).unwrap();
        assert!(
            run(&request, &AtomicBool::new(false))
                .unwrap()
                .publish(state.scene.as_ref())
                .unwrap()
                > 0
        );
        let map = play_map(&state).unwrap().unwrap();
        assert!(
            map.find_path([-2.0, 0.5, 0.0].into(), [2.0, 0.5, 0.0].into())
                .is_ok()
        );

        state
            .scene
            .as_mut()
            .unwrap()
            .edit_object("floor", None, |object| {
                object.transform.position = [1.0, 0.0, 0.0].into();
                Ok(())
            })
            .unwrap();
        assert!(play_map(&state).err().unwrap().contains("stale"));

        std::fs::write(root.join("Assets/scenes/main.rvenav"), b"broken").unwrap();
        assert!(play_map(&state).is_err());
        drop(state);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_cancelled_bake_writes_nothing() {
        let (root, mut state) = state(SCENE);
        let request = prepare(&state).unwrap();
        assert!(run(&request, &AtomicBool::new(true)).is_err());
        assert!(!root.join("Assets/scenes/main.rvenav").exists());

        let (_sender, receiver) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        state.nav_bake.worker = Some(Worker {
            cancelled: Arc::clone(&cancelled),
            receiver,
        });
        assert_eq!(
            start(&mut state).unwrap_err(),
            "a navigation bake is already running"
        );
        state.nav_bake.cancel();
        assert!(cancelled.load(Ordering::Relaxed));
        assert_eq!(state.nav_bake.status(), &NavBakeStatus::Cancelled);
        assert!(!state.nav_bake.is_running());
        drop(state);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_finished_worker_reports_its_result_once() {
        let (root, state) = state(SCENE);
        let mut bake = NavBake::default();
        for (result, status) in [
            (
                run(&prepare(&state).unwrap(), &AtomicBool::new(false)).map(|mut p| {
                    p.polygons = 3;
                    p
                }),
                NavBakeStatus::Succeeded(3),
            ),
            (
                Err("too large".to_owned()),
                NavBakeStatus::Failed("too large".to_owned()),
            ),
        ] {
            let (sender, receiver) = mpsc::channel();
            bake.worker = Some(Worker {
                cancelled: Arc::default(),
                receiver,
            });
            assert!(bake.poll(state.scene.as_ref()).is_none());
            sender.send(result).unwrap();
            assert!(bake.poll(state.scene.as_ref()).is_some());
            assert_eq!(bake.status(), &status);
            assert!(bake.poll(state.scene.as_ref()).is_none());
        }
        drop(state);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn navigation_rechecks_only_collider_model_inputs_including_external_buffers() {
        let scene = r#"
[navigation]
[[assets]]
path = "/floor.gltf"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "floor"
static = true
[objects.mesh_renderer]
model = "/floor.gltf"
[objects.collider]
shape = "triangle_mesh"
"#;
        let (root, state) = state(scene);
        let assets = root.join("Assets");
        let path = assets.join("floor.bin");
        let model = assets.join("floor.gltf");
        let geometry = r#"{
            "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0]}],
            "nodes":[{"mesh":0}],"meshes":[{"primitives":[{"attributes":{"POSITION":0}}]}],
            "buffers":[{"uri":"floor.bin","byteLength":72}],
            "bufferViews":[{"buffer":0,"byteLength":72,"target":34962}],
            "accessors":[{"bufferView":0,"componentType":5126,"count":6,"type":"VEC3",
              "min":[-4,0,-4],"max":[4,0,4]}]
        }"#;
        let vertices = [
            -4f32, 0., -4., -4., 0., 4., 4., 0., 4., -4., 0., -4., 4., 0., 4., 4., 0., -4.,
        ];
        let mut bytes = vertices
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect::<Vec<_>>();
        std::fs::write(&model, geometry).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let request = prepare(&state).unwrap();
        let prepare_bake = || run(&request, &AtomicBool::new(false)).unwrap();
        let valid = prepare_bake();
        std::fs::write(assets.join("unrelated.gltf"), b"changed").unwrap();
        assert!(valid.publish(state.scene.as_ref()).unwrap() > 0);
        let stale = prepare_bake();
        let temp = stale.temp.clone();
        // Replace only a vertex in the external buffer without changing length.
        bytes[4..8].copy_from_slice(&1f32.to_le_bytes());
        std::fs::write(&path, &bytes).unwrap();
        std::fs::write(&request.file, b"previous mesh").unwrap();
        let error = stale.publish(state.scene.as_ref()).unwrap_err();
        assert!(error.contains("floor.bin"), "{error}");
        assert!(!temp.exists());
        assert_eq!(std::fs::read(&request.file).unwrap(), b"previous mesh");
        let stale = prepare_bake();
        std::fs::write(model, b"broken").unwrap();
        assert!(
            stale
                .publish(state.scene.as_ref())
                .unwrap_err()
                .contains("floor.gltf")
        );
        drop(state);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn terrain_bake_rejects_an_outdated_worker_before_publication() {
        let (root, mut state) = state(SCENE);
        let request = prepare(&state).unwrap();
        std::fs::write(&request.file, b"previous").unwrap();
        let product = run(&request, &AtomicBool::new(false)).unwrap();
        let temp = product.temp.clone();
        state
            .scene
            .as_mut()
            .unwrap()
            .edit_object("floor", None, |obj| {
                obj.transform.position = [2., 0., 0.].into();
                Ok(())
            })
            .unwrap();
        assert!(
            product
                .publish(state.scene.as_ref())
                .unwrap_err()
                .contains("changed")
        );
        assert!(!temp.exists());
        assert_eq!(std::fs::read(&request.file).unwrap(), b"previous");
        drop(state);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn scenes_without_the_section_need_no_mesh_and_cannot_be_baked() {
        let (root, mut state) = state(&SCENE.replace("[navigation]\n", ""));
        assert!(play_map(&state).unwrap().is_none());
        assert_eq!(
            start(&mut state).unwrap_err(),
            "the scene has no navigation settings"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(root);
    }
    fn terrain_state(
        side: i32,
        cell: f32,
    ) -> (crate::terrain_edit::streaming_tests::Files, EditorState) {
        use crate::terrain_edit::streaming_tests::{Files, SCENE as TERRAIN, grid};
        let files = Files::new(grid(side, 1));
        let root = files.assets.parent().unwrap();
        let text = format!("[navigation]\ncell_size={cell:?}\n{TERRAIN}");
        std::fs::write(files.assets.join("main.rvescene"), &text).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id='game'\nname='Game'\nversion='1'\n[[scenes]]\npath='/main.rvescene'\n",
        )
        .unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(root).unwrap());
        state.scene = Some(files.open_as(&text));
        (files, state)
    }

    fn complete_bake(state: &mut EditorState) -> Result<usize, String> {
        start(state)?;
        // Wait for the actual worker result, without a wall-clock sleep.
        let w = state.nav_bake.worker.take().unwrap();
        w.receiver.recv().unwrap()?.publish(state.scene.as_ref())
    }

    #[test]
    fn terrain_bake_loads_dirty_versions_and_rejects_a_subsequent_undo() {
        use crate::terrain_brush::{Tool, tests::brush};
        let (_files, mut state) = terrain_state(9, 1.);
        let scene = state.scene.as_mut().unwrap();
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
            .unwrap();
        assert!(complete_bake(&mut state).unwrap() > 0);
        assert!(play_map(&state).unwrap().is_some());
        assert!(state.scene.as_mut().unwrap().undo());
        assert!(play_map(&state).is_err());
    }

    #[test]
    #[ignore = "explicit flat 4096 editor navigation bake at 1 metre"]
    fn terrain_editor_nav_4096_one_metre() {
        measure_bake(1.);
    }
    #[test]
    #[ignore = "explicit flat 4096 editor navigation index rejection at 0.2 metres"]
    fn terrain_editor_nav_4096_default() {
        measure_bake(0.2);
    }
    fn measure_bake(cell: f32) {
        use crate::terrain_edit::{pages::version_io, streaming_tests::peak_rss};
        let (_files, mut state) = terrain_state(64, cell);
        let started = std::time::Instant::now();
        let result = complete_bake(&mut state);
        let scene = state.scene.as_ref().unwrap();
        let pages = scene.terrain_for_object("earth").unwrap().pages().unwrap();
        let file = prepare(&state).unwrap().file;
        let bytes = file.metadata().map_or(0, |m| m.len());
        eprintln!(
            "editor nav 4096 {cell}m {:?} result={result:?} bytes={bytes} peak_rss={} source_read_calls_bytes_cache_peak={:?} cumulative_version_io={:?}",
            started.elapsed(),
            peak_rss(),
            pages.metrics(),
            version_io()
        );
        if cell == 1. {
            assert!(result.unwrap() > 0 && bytes > 0);
            assert!(play_map(&state).unwrap().is_some());
        } else {
            let error = result.unwrap_err();
            assert!(error.contains("64 MiB") && error.contains("0.2"), "{error}");
            assert!(!file.exists());
        }
    }
}
