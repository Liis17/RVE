//! Background bake of the open scene's navigation mesh and its loading for embedded Play.

use crate::console::LogLevel;
use crate::state::EditorState;
use crate::terrain_edit::EditorTerrains;
use engine_assets::Assets;
use engine_nav::NavMap;
use engine_nav_scene::NavInputs;
use engine_physics::ModelGeometry;
use engine_resources::ResourceHandle;
use engine_scene::World;
use engine_terrain::Terrain;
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
    terrains: BTreeMap<String, Arc<Terrain>>,
}

struct Worker {
    cancelled: Arc<AtomicBool>,
    receiver: Receiver<Result<usize, String>>,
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
    pub fn poll(&mut self) -> Option<(LogLevel, String)> {
        let result = match self.worker.as_ref()?.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Err("the bake worker panicked".to_owned()),
        };
        self.worker = None;
        Some(match result {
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
                .terrain_arc();
            Ok((path, terrain))
        })
        .collect::<Result<_, String>>()?;
    Ok(Request {
        file,
        world,
        assets: project.assets.clone(),
        terrains,
    })
}

fn run(request: &Request, cancelled: &AtomicBool) -> Result<usize, String> {
    let models = engine_nav_scene::collider_models(&request.world)
        .iter()
        .map(|path| crate::play::collider_geometry(&request.assets, path))
        .collect::<Result<Vec<_>, _>>()?;
    let inputs = NavInputs {
        world: &request.world,
        models: &models,
        terrain: &|path| request.terrains.get(path).map(Arc::as_ref),
    };
    let cancelled = || cancelled.load(Ordering::Relaxed);
    crate::scene_edit::write_atomic_with(&request.file, |file| {
        let mut output = BufWriter::new(file);
        let summary = engine_nav_scene::bake(inputs, &mut output, &cancelled)
            .map_err(|error| error.to_string())?;
        output.flush().map_err(|error| error.to_string())?;
        if cancelled() {
            return Err("cancelled".to_owned());
        }
        Ok(summary.polygons)
    })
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
        let hash = engine_nav_scene::input_hash(NavInputs {
            world,
            models,
            terrain: &|path| Some(terrains.by_path(path)?.terrain()),
        })
        .map_err(|error| error.to_string())?;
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
        assert!(run(&request, &AtomicBool::new(false)).unwrap() > 0);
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
        let mut bake = NavBake::default();
        for (result, status) in [
            (Ok(3), NavBakeStatus::Succeeded(3)),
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
            assert!(bake.poll().is_none());
            sender.send(result).unwrap();
            assert!(bake.poll().is_some());
            assert_eq!(bake.status(), &status);
            assert!(bake.poll().is_none());
        }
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
}
