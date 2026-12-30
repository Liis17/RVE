//! Background import of GeoTIFF and OSM files into a `.rvegeo` asset.
use crate::{
    console::LogLevel,
    mcp::{assets, paths},
    project::OpenProject,
    scene_edit::EditorScene,
    state::EditorState,
    terrain_edit::{GeneratorState, TerrainRegistryId},
    terrain_generate,
};
use engine_files::VirtualPath;
use engine_geo_import::{Import, ImportRequest, Report};
use engine_terrain_gen::{
    BaseSettings, ErosionSettings, GeneratorSettings, GeoBase, GeoSettings, Grid, LatLon,
};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::JoinHandle,
};

/// Limit of `engine_geo_import`.
pub const MAX_HEIGHT_FILES: usize = 16;

/// Keeps real relief recognizable: the default erosion is meant for noise.
pub fn weak_erosion() -> ErosionSettings {
    ErosionSettings {
        strength: 0.1,
        duration: 0.2,
        rain: 0.3,
        thermal: 0.1,
        ..ErosionSettings::default()
    }
}

/// Makes the area the height base; erosion changed by the user stays.
pub fn use_geo_base(settings: &mut GeneratorSettings, base: GeoBase) {
    settings.base = BaseSettings::Geo(base);
    if settings.erosion == ErosionSettings::default() {
        settings.erosion = weak_erosion();
    }
}

/// Side of an area in kilometres that covers the grid at the current placement.
pub fn default_size_km(settings: &GeneratorSettings, grid: Grid, cell_size: f64) -> f64 {
    let (scale, offset) = settings
        .geo
        .as_ref()
        .map_or((1.0, [0.0; 2]), |geo| (geo.scale, geo.offset));
    let mut reach = 0.0_f64;
    for (axis, offset) in offset.into_iter().enumerate() {
        let start = f64::from(grid.origin[axis]);
        for chunk in [start, start + f64::from(grid.size[axis])] {
            let metres = chunk * engine_terrain::CHUNK_CELLS as f64 * cell_size;
            reach = reach.max((metres / scale + offset).abs());
        }
    }
    ((reach * 2.0 / 100.0).ceil() / 10.0).clamp(1.0, 200.0)
}

fn terrain_size_km(scene: &EditorScene, slot: u64) -> Result<f64, String> {
    let entry = scene
        .terrains()
        .by_slot(slot)
        .ok_or("terrain is not loaded")?;
    let settings = entry.generator().settings()?;
    let grid = settings
        .grid
        .or_else(|| {
            let input = terrain_generate::Input::capture(scene, slot, PathBuf::new());
            input.ok().map(|input| input.grid())
        })
        .unwrap_or(Grid {
            origin: [0, 0],
            size: [1, 1],
        });
    let cell_size = entry.desc().cell_size;
    Ok(default_size_km(&settings, grid, cell_size))
}

/// File inside Assets and its virtual path.
pub fn resolve_output(
    project: &OpenProject,
    output: &str,
) -> Result<(PathBuf, VirtualPath), String> {
    let extension = Path::new(output).extension();
    if !extension.is_some_and(|v| v.eq_ignore_ascii_case("rvegeo")) {
        return Err("output must be a .rvegeo file".into());
    }
    let file = paths::resolve_write_path(&project.root, output)?;
    assets::validate_name(&file.file_name().unwrap_or_default().to_string_lossy())?;
    if file.is_dir() {
        return Err(format!("{output} is a folder"));
    }
    let path = assets::virtual_asset_path(&project.root, &file)?;
    let path = VirtualPath::parse(&path).map_err(|e| format!("{output}: {e}"))?;
    Ok((file, path))
}

pub struct Request {
    pub heights: Vec<PathBuf>,
    pub osm: Option<PathBuf>,
    /// Without it the center of the height files is used.
    pub center: Option<LatLon>,
    /// Without it the area covers the terrain grid.
    pub size_km: Option<f64>,
    /// Path relative to Assets.
    pub output: String,
    pub overwrite: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Running(f32),
    Cancelling,
    Cancelled,
    Failed(String),
    Done {
        report: Report,
        heights: bool,
        osm: bool,
        /// Why the generator settings were left alone.
        settings_error: Option<String>,
    },
}

/// The running or the last import.
pub struct Current {
    pub id: u64,
    pub output: VirtualPath,
    pub status: Status,
    target: Target,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Target {
    registry: TerrainRegistryId,
    pub slot: u64,
}
impl Target {
    pub fn new(scene: &EditorScene, slot: u64) -> Self {
        Self {
            registry: scene.terrains().registry_id,
            slot,
        }
    }
    pub fn exists(self, scene: Option<&EditorScene>) -> bool {
        scene.is_some_and(|scene| {
            self.registry == scene.terrains().registry_id
                && scene.terrains().by_slot(self.slot).is_some()
        })
    }
}

struct Finished {
    report: Report,
    osm: bool,
    /// Lowest point; absent without heights.
    base_height: Option<f64>,
}
enum Event {
    Progress(f32),
    Finished(Result<Finished, String>),
}
struct Job {
    captured: GeneratorState,
    /// Set once: either by a cancellation or by the worker before it writes the file.
    closed: Arc<AtomicBool>,
    events: Receiver<Event>,
    worker: JoinHandle<()>,
}

#[derive(Default)]
pub struct GeoImport {
    pub form: Option<Form>,
    pub current: Option<Current>,
    job: Option<Job>,
    last_id: u64,
}

impl EditorState {
    pub(crate) fn poll_terrain_import(&mut self, playing: bool) -> Option<(LogLevel, String)> {
        // Publishing modifies the generator and the scene revision. A writer
        // that has already committed must accept its disk snapshot first.
        if self.terrain_saving.is_some() {
            return None;
        }
        let scene = match &mut self.viewer {
            Some(viewer) => viewer.scene.as_mut(),
            None => self.scene.as_mut(),
        };
        self.terrain_geo_import.poll(scene, playing)
    }
}

impl GeoImport {
    pub fn is_running(&self) -> bool {
        self.job.is_some()
    }
    pub fn needs_poll(&self) -> bool {
        self.is_running() || self.form.as_ref().is_some_and(|form| form.waiting)
    }
    /// The running or the last import of this terrain.
    pub fn current_for(&self, target: Target) -> Option<&Current> {
        self.current.as_ref().filter(|v| v.target == target)
    }
    /// False when nothing runs, or the file is already being written.
    pub fn cancel(&mut self) -> bool {
        let (Some(job), Some(current)) = (&self.job, &mut self.current) else {
            return false;
        };
        if job.closed.swap(true, Ordering::AcqRel) {
            return false;
        }
        current.status = Status::Cancelling;
        true
    }
    pub fn close(&mut self) {
        self.cancel();
        self.form = None;
    }
    /// Returns a Console message when the import ends.
    pub fn poll(
        &mut self,
        scene: Option<&mut EditorScene>,
        playing: bool,
    ) -> Option<(LogLevel, String)> {
        let current = self.current.as_mut()?;
        let result = loop {
            match self.job.as_ref()?.events.try_recv().ok()? {
                Event::Progress(v) if current.status != Status::Cancelling => {
                    current.status = Status::Running(v);
                }
                Event::Progress(_) => {}
                Event::Finished(result) => break result,
            }
        };
        let job = self.job.take()?;
        let _ = job.worker.join();
        let output = &current.output;
        let finished = match result {
            Ok(finished) => finished,
            Err(_) if current.status == Status::Cancelling => {
                current.status = Status::Cancelled;
                return Some((LogLevel::Info, "Real-world import cancelled".into()));
            }
            Err(error) => {
                current.status = Status::Failed(error.clone());
                return Some((LogLevel::Error, format!("Real-world import: {error}")));
            }
        };
        let settings_error = if playing {
            Err("Play is running".into())
        } else {
            scene.ok_or("no scene is open".into()).and_then(|scene| {
                publish(
                    scene,
                    current.target,
                    &job.captured,
                    output,
                    finished.base_height,
                )
            })
        }
        .err()
        .map(|reason: String| {
            format!("{output} was saved, but the generator settings were left alone: {reason}")
        });
        let message = match &settings_error {
            Some(error) => (LogLevel::Warn, error.clone()),
            None => (LogLevel::Info, format!("Imported {output}")),
        };
        current.status = Status::Done {
            report: finished.report,
            heights: finished.base_height.is_some(),
            osm: finished.osm,
            settings_error,
        };
        Some(message)
    }
    #[cfg(test)]
    pub fn finish_for_tests(
        &mut self,
        scene: Option<&mut EditorScene>,
        playing: bool,
    ) -> Option<(LogLevel, String)> {
        while !self.job.as_ref()?.worker.is_finished() {
            std::thread::yield_now();
        }
        self.poll(scene, playing)
    }
}
impl Drop for GeoImport {
    fn drop(&mut self) {
        self.cancel();
        if let Some(job) = self.job.take() {
            let _ = job.worker.join();
        }
    }
}

/// One Undo entry with everything the imported file changes.
fn publish(
    scene: &mut EditorScene,
    target: Target,
    captured: &GeneratorState,
    path: &VirtualPath,
    base_height: Option<f64>,
) -> Result<(), String> {
    let entry = scene
        .terrains()
        .by_slot(target.slot)
        .filter(|entry| target.exists(Some(scene)) && entry.generator() == captured)
        .ok_or("the scene, terrain or generator settings changed during the import")?;
    let terrain = entry.path().to_owned();
    let mut settings = captured.settings()?;
    let geo = settings
        .geo
        .get_or_insert_with(|| Box::new(GeoSettings::new(path.clone())));
    geo.path = path.clone();
    if let Some(height) = base_height {
        geo.base_height = height;
        if !matches!(settings.base, BaseSettings::Geo(_)) {
            use_geo_base(&mut settings, GeoBase::default());
        }
    }
    scene.set_terrain_generator_by_path(&terrain, GeneratorState::Loaded(settings), None)
}

/// Checks everything that needs no file contents and starts the worker.
pub fn start(state: &mut EditorState, slot: u64, request: Request) -> Result<u64, String> {
    let project = state.project.as_ref().ok_or("no project is open")?;
    let scene = state.scene.as_ref().ok_or("no scene is open")?;
    if state.is_playing() {
        return Err("real-world import is unavailable during Play".into());
    }
    if state.terrain_generate.is_applying() || state.editor_modal_open() {
        return Err("terrain job or editor modal is active".into());
    }
    if state.terrain_geo_import.is_running() {
        return Err("a real-world import is already running".into());
    }
    let default_size = terrain_size_km(scene, slot)?;
    let captured = scene.terrains().by_slot(slot).unwrap().generator().clone();
    if request.heights.is_empty() && request.osm.is_none() {
        return Err("add GeoTIFF height files or an OSM file".into());
    }
    for source in request.heights.iter().chain(&request.osm) {
        if !source.is_absolute() {
            return Err(format!("{}: expected an absolute path", source.display()));
        }
        assets::check_source_file(source)?;
    }
    let size = request.size_km.unwrap_or(default_size) * 1000.0;
    match request.center {
        Some(center) => engine_terrain_gen::validate_place(center, size)?,
        None if request.heights.is_empty() => {
            return Err("center is required without height files".into());
        }
        None => {}
    }
    let (file, output) = resolve_output(project, &request.output)?;
    if !request.overwrite && file.exists() {
        return Err(already_exists(&output));
    }

    let closed = Arc::new(AtomicBool::new(false));
    let (sender, events) = mpsc::channel();
    let worker = {
        let (closed, output) = (closed.clone(), output.clone());
        std::thread::spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run(request, size, &file, &output, &closed, &sender)
            }))
            .unwrap_or_else(|_| Err("import worker panicked".into()));
            let _ = sender.send(Event::Finished(result));
        })
    };
    let target = Target::new(scene, slot);
    let import = &mut state.terrain_geo_import;
    import.last_id += 1;
    import.current = Some(Current {
        id: import.last_id,
        output,
        status: Status::Running(0.0),
        target,
    });
    import.job = Some(Job {
        captured,
        closed,
        events,
        worker,
    });
    Ok(import.last_id)
}

fn already_exists(output: &VirtualPath) -> String {
    format!("{output} already exists; overwriting it must be confirmed")
}

fn run(
    request: Request,
    size: f64,
    file: &Path,
    output: &VirtualPath,
    closed: &AtomicBool,
    events: &Sender<Event>,
) -> Result<Finished, String> {
    let center = match request.center {
        Some(center) => center,
        None => engine_geo_import::inspect(&request.heights)?.center,
    };
    let threads =
        std::thread::available_parallelism().map_or(1, |n| n.get().saturating_sub(1).max(1));
    let Import { area, report } = engine_geo_import::import(
        &ImportRequest {
            heights: request.heights,
            osm: request.osm,
            center,
            size,
        },
        threads,
        |v| {
            // The rest is packing and writing.
            let _ = events.send(Event::Progress(v * 0.95));
        },
        closed,
    )?;
    let bytes = area.encode()?;
    if closed.swap(true, Ordering::AcqRel) {
        return Err("import cancelled".into());
    }
    if !request.overwrite && file.exists() {
        return Err(already_exists(output));
    }
    crate::scene_edit::write_atomic(file, &bytes)?;
    Ok(Finished {
        report,
        osm: area.osm.is_some(),
        base_height: area.heights.map(|grid| {
            let lowest = grid.heights.into_iter().fold(f32::INFINITY, f32::min);
            f64::from(lowest)
        }),
    })
}

/// Contents of the import window.
pub struct Form {
    pub target: Target,
    pub heights: Vec<PathBuf>,
    pub osm: Option<PathBuf>,
    pub center: LatLon,
    pub size_km: f64,
    pub output: String,
    /// The user was asked about replacing the existing file.
    pub confirm_overwrite: bool,
    pub error: Option<String>,
    /// Import started from this window.
    pub import: Option<u64>,
    /// A system dialog is open or file headers are being read.
    pub waiting: bool,
    sender: Sender<Answer>,
    answers: Receiver<Answer>,
}
enum Answer {
    Heights(Vec<PathBuf>),
    Osm(Option<PathBuf>),
    Center(Result<LatLon, String>),
}
impl Form {
    pub fn new(scene: &EditorScene, slot: u64) -> Result<Self, String> {
        let size_km = terrain_size_km(scene, slot)?;
        let entry = scene.terrains().by_slot(slot).unwrap();
        let output = match entry.generator().settings()?.geo {
            Some(geo) => geo.path.to_string(),
            None => Path::new(entry.path())
                .with_extension("rvegeo")
                .to_string_lossy()
                .into_owned(),
        };
        let (sender, answers) = mpsc::channel();
        Ok(Self {
            target: Target::new(scene, slot),
            heights: Vec::new(),
            osm: None,
            center: LatLon { lat: 0.0, lon: 0.0 },
            size_km,
            output: output.replace('\\', "/").trim_start_matches('/').to_owned(),
            confirm_overwrite: false,
            error: None,
            import: None,
            waiting: false,
            sender,
            answers,
        })
    }
    pub fn pick_heights(&mut self) {
        // macOS requires the dialog to be created on the main thread; only waiting moves away.
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("GeoTIFF", &["tif", "tiff"])
            .pick_files();
        self.answer(move || {
            let files = wait(dialog).unwrap_or_default();
            Answer::Heights(files.iter().map(|v| v.path().to_owned()).collect())
        });
    }
    pub fn pick_osm(&mut self) {
        let dialog = rfd::AsyncFileDialog::new()
            .add_filter("OpenStreetMap", &["osm", "pbf"])
            .pick_file();
        self.answer(move || Answer::Osm(wait(dialog).map(|v| v.path().to_owned())));
    }
    pub fn find_center(&mut self) {
        let files = self.heights.clone();
        self.answer(move || {
            Answer::Center(engine_geo_import::inspect(&files).map(|extent| extent.center))
        });
    }
    fn answer(&mut self, work: impl FnOnce() -> Answer + Send + 'static) {
        self.waiting = true;
        self.error = None;
        let sender = self.sender.clone();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
    }
    pub fn poll(&mut self) {
        let Ok(answer) = self.answers.try_recv() else {
            return;
        };
        self.waiting = false;
        match answer {
            Answer::Heights(files) => self.add_heights(files),
            Answer::Osm(file) => self.osm = file.or(self.osm.take()),
            Answer::Center(Ok(center)) => self.center = center,
            Answer::Center(Err(error)) => self.error = Some(error),
        }
    }
    pub fn add_heights(&mut self, files: Vec<PathBuf>) {
        let first = self.heights.is_empty() && !files.is_empty();
        for file in files {
            if self.heights.contains(&file) {
                continue;
            }
            if self.heights.len() == MAX_HEIGHT_FILES {
                self.error = Some(format!("At most {MAX_HEIGHT_FILES} GeoTIFF files"));
                return;
            }
            self.heights.push(file);
        }
        // Nobody has entered a place yet.
        if first && self.center == (LatLon { lat: 0.0, lon: 0.0 }) {
            self.find_center();
        }
    }
    pub fn request(&self, overwrite: bool) -> Request {
        Request {
            heights: self.heights.clone(),
            osm: self.osm.clone(),
            center: Some(self.center),
            size_km: Some(self.size_km),
            output: self.output.trim().to_owned(),
            overwrite,
        }
    }
}

/// Blocks the current thread until the dialog closes.
fn wait<T>(future: impl Future<Output = T>) -> T {
    struct Unpark(std::thread::Thread);
    impl std::task::Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Arc::new(Unpark(std::thread::current())).into();
    let mut context = std::task::Context::from_waker(&waker);
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
        std::thread::park();
    }
}

/// Small source files around 43.35° N, 42.45° E.
#[cfg(test)]
pub mod fixtures {
    use super::LatLon;

    pub const CENTER: LatLon = LatLon {
        lat: 43.35,
        lon: 42.45,
    };
    const SIDE: u16 = 50;

    /// 32-bit float GeoTIFF in EPSG:4326 with a step of 0.001°, rising from 500 m eastwards.
    pub fn geotiff() -> Vec<u8> {
        let shorts = |v: &[u16]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
        let doubles = |v: &[f64]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<_>>();
        let samples: Vec<u8> = (0..SIDE)
            .flat_map(|_| 0..SIDE)
            .flat_map(|x| (500.0 + f32::from(x)).to_le_bytes())
            .collect();
        let half = f64::from(SIDE) * 0.0005;
        let keys = [1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326];
        // Tag, type (3 = u16, 4 = u32, 12 = f64) and value.
        let mut tags = vec![
            (256, 3, shorts(&[SIDE])),
            (257, 3, shorts(&[SIDE])),
            (258, 3, shorts(&[32])),
            (259, 3, shorts(&[1])),
            (262, 3, shorts(&[1])),
            (273, 4, 8u32.to_le_bytes().to_vec()),
            (277, 3, shorts(&[1])),
            (278, 3, shorts(&[SIDE])),
            (279, 4, (samples.len() as u32).to_le_bytes().to_vec()),
            (339, 3, shorts(&[3])),
            (33550, 12, doubles(&[0.001, 0.001, 0.0])),
            (
                33922,
                12,
                doubles(&[0.0, 0.0, 0.0, CENTER.lon - half, CENTER.lat + half, 0.0]),
            ),
            (34735, 3, shorts(&keys)),
        ];
        let mut out = b"II*\0".to_vec();
        out.extend((8 + samples.len() as u32).to_le_bytes());
        out.extend(samples);
        let mut extra = out.len() as u32 + 2 + tags.len() as u32 * 12 + 4;
        let mut tail: Vec<u8> = Vec::new();
        out.extend((tags.len() as u16).to_le_bytes());
        for (tag, kind, value) in &mut tags {
            let size = match kind {
                3 => 2,
                4 => 4,
                _ => 8,
            };
            out.extend((*tag as u16).to_le_bytes());
            out.extend((*kind as u16).to_le_bytes());
            out.extend((value.len() as u32 / size).to_le_bytes());
            if value.len() <= 4 {
                value.resize(4, 0);
                out.extend(value.iter());
            } else {
                out.extend(extra.to_le_bytes());
                extra += value.len() as u32;
                tail.extend(value.iter());
            }
        }
        out.extend([0; 4]);
        out.extend(tail);
        out
    }

    /// A wood and a residential road.
    pub const OSM: &str = "<osm version='0.6'>
<node id='1' lat='43.349' lon='42.449'/><node id='2' lat='43.349' lon='42.451'/>
<node id='3' lat='43.351' lon='42.451'/><node id='4' lat='43.351' lon='42.449'/>
<way id='1'><nd ref='1'/><nd ref='2'/><nd ref='3'/><nd ref='4'/><nd ref='1'/><tag k='natural' v='wood'/></way>
<way id='2'><nd ref='1'/><nd ref='3'/><tag k='highway' v='residential'/></way>
</osm>";
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};
    use engine_terrain_gen::{GeoArea, GeoClass};

    struct Fixture {
        folder: PathBuf,
        state: EditorState,
        slot: u64,
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            self.state.terrain_geo_import = GeoImport::default();
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }
    impl Fixture {
        fn new(name: &str) -> Self {
            let folder =
                std::env::temp_dir().join(format!("rve-geo-import-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("a.tif"), fixtures::geotiff()).unwrap();
            std::fs::write(folder.join("map.osm"), fixtures::OSM).unwrap();
            let root = crate::new_project::create_project("Fixture", &folder).unwrap();
            let mut state = EditorState::new(None);
            state.project = Some(OpenProject::open(&root).unwrap());
            state.scene = Some(EditorScene::new_untitled().unwrap());
            let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "a.png")]);
            desc.chunks = vec![ChunkCoord::new(-1, -1), ChunkCoord::new(0, 0)];
            let slot = state
                .scene
                .as_mut()
                .unwrap()
                .terrains_mut()
                .add_loaded("Terrain.rveterrain".into(), Terrain::new(desc).unwrap())
                .unwrap();
            Self {
                folder,
                state,
                slot,
            }
        }
        fn request(&self) -> Request {
            Request {
                heights: vec![self.folder.join("a.tif")],
                osm: Some(self.folder.join("map.osm")),
                center: None,
                size_km: None,
                output: "map.rvegeo".into(),
                overwrite: false,
            }
        }
        fn start(&mut self, request: Request) -> Result<u64, String> {
            start(&mut self.state, self.slot, request)
        }
        fn finish(&mut self, playing: bool) -> Status {
            let state = &mut self.state;
            state
                .terrain_geo_import
                .finish_for_tests(state.scene.as_mut(), playing)
                .unwrap();
            assert!(!state.terrain_geo_import.needs_poll());
            state
                .terrain_geo_import
                .current
                .as_ref()
                .unwrap()
                .status
                .clone()
        }
        fn set(&mut self, settings: &str) -> GeneratorState {
            let settings = GeneratorSettings::from_toml(settings).unwrap();
            let state = GeneratorState::Loaded(settings);
            self.scene()
                .set_terrain_generator_by_path("Terrain.rveterrain", state.clone(), None)
                .unwrap();
            state
        }
        fn scene(&mut self) -> &mut EditorScene {
            self.state.scene.as_mut().unwrap()
        }
        fn generator(&mut self) -> GeneratorState {
            let slot = self.slot;
            let entry = self.scene().terrains().by_slot(slot).unwrap();
            entry.generator().clone()
        }
        fn assets(&self) -> PathBuf {
            let project = self.state.project.as_ref().unwrap();
            project.assets_dir.root().to_owned()
        }
        fn area(&self) -> GeoArea {
            GeoArea::decode(&std::fs::read(self.assets().join("map.rvegeo")).unwrap()).unwrap()
        }
        /// Files of the import in Assets, including temporary ones.
        fn written(&self) -> Vec<String> {
            let names = std::fs::read_dir(self.assets()).unwrap();
            let mut names: Vec<_> = names
                .map(|v| v.unwrap().file_name().into_string().unwrap())
                .filter(|v| ["map", "a.tif"].iter().any(|start| v.starts_with(start)))
                .collect();
            names.sort();
            names
        }
    }

    #[test]
    fn one_undo_entry_sets_everything_and_the_default_area_covers_the_grid() {
        let mut f = Fixture::new("undo");
        f.start(f.request()).unwrap();
        let Status::Done {
            report,
            heights: true,
            osm: true,
            settings_error: None,
        } = f.finish(false)
        else {
            panic!()
        };
        assert_eq!(report.objects[GeoClass::Forest as usize], 1);
        assert_eq!(report.objects[GeoClass::Road as usize], 1);
        assert_eq!(f.written(), ["map.rvegeo"]);
        let area = f.area();
        let grid = area.heights.as_ref().unwrap();
        let lowest = grid.heights.iter().copied().fold(f32::INFINITY, f32::min);
        assert!((500.0..530.0).contains(&lowest));
        let mut settings = f.generator().settings().unwrap();
        let geo = settings.geo.as_ref().unwrap();
        assert_eq!(geo.path.as_str(), "map.rvegeo");
        assert_eq!(geo.base_height, f64::from(lowest));
        assert_eq!(settings.base, BaseSettings::Geo(GeoBase::default()));
        assert_eq!(settings.erosion, weak_erosion());

        settings.grid = Some(Grid {
            origin: [-1, -1],
            size: [2, 2],
        });
        let slot = f.slot;
        let entry = f.scene().terrains().by_slot(slot).unwrap();
        let desc = entry.desc().clone();
        engine_terrain_gen::prepare(settings, desc, None, Some(area.into()))
            .unwrap()
            .draft(1, |_| {}, &AtomicBool::new(false))
            .unwrap();

        assert!(f.scene().undo());
        assert_eq!(f.generator(), GeneratorState::Missing);
        assert!(!f.scene().undo());
        assert_eq!(f.written(), ["map.rvegeo"]);
    }

    #[test]
    fn placement_and_changed_erosion_stay_and_osm_alone_keeps_the_base() {
        let mut f = Fixture::new("keep");
        let before = f.set(
            "[geo]\npath='old.rvegeo'\nscale=0.5\nbase_height=7.0\noffset=[10.0,20.0]\n\
             [geo.roads]\nreach=9.0\n[erosion]\nrain=0.9",
        );
        let mut request = f.request();
        request.heights.clear();
        request.center = Some(fixtures::CENTER);
        f.start(request).unwrap();
        assert!(matches!(
            f.finish(false),
            Status::Done {
                heights: false,
                settings_error: None,
                ..
            }
        ));
        let mut expected = before.settings().unwrap();
        expected.geo.as_mut().unwrap().path = VirtualPath::parse("map.rvegeo").unwrap();
        assert_eq!(f.generator().settings().unwrap(), expected);

        f.start(Request {
            osm: None,
            overwrite: true,
            ..f.request()
        })
        .unwrap();
        assert!(matches!(
            f.finish(false),
            Status::Done {
                osm: false,
                settings_error: None,
                ..
            }
        ));
        let geo = expected.geo.as_mut().unwrap();
        geo.base_height = f.generator().settings().unwrap().geo.unwrap().base_height;
        assert!(geo.base_height >= 500.0);
        expected.base = BaseSettings::Geo(GeoBase::default());
        assert_eq!(f.generator().settings().unwrap(), expected);
        assert!(f.scene().undo());
        assert!(f.scene().undo());
        assert_eq!(f.generator(), before);
    }

    #[test]
    fn terrain_import_waits_for_save_before_publishing_settings() {
        let mut f = Fixture::new("save");
        f.start(f.request()).unwrap();
        let revision = f.scene().revision();
        f.state.terrain_saving = Some(Arc::new(crate::terrain_edit::SaveControl::default()));
        while !f
            .state
            .terrain_geo_import
            .job
            .as_ref()
            .unwrap()
            .worker
            .is_finished()
        {
            std::thread::yield_now();
        }
        assert!(f.state.poll_terrain_import(false).is_none());
        assert_eq!(f.scene().revision(), revision);
        assert!(f.state.terrain_geo_import.needs_poll());
        f.state.terrain_saving = None;
        assert!(f.state.poll_terrain_import(false).is_some());
        assert_ne!(f.scene().revision(), revision);
        assert!(!f.state.terrain_geo_import.needs_poll());
        assert!(f.scene().undo());
        assert_eq!(f.generator(), GeneratorState::Missing);
    }

    #[test]
    fn a_changed_document_keeps_the_file_and_its_settings() {
        for case in ["settings", "scene", "terrain", "play"] {
            let mut f = Fixture::new(case);
            f.start(f.request()).unwrap();
            match case {
                "settings" => drop(f.set("seed=5")),
                "scene" => {
                    // Another scene reuses the slot number for its own terrain.
                    let mut scene = EditorScene::new_untitled().unwrap();
                    let desc = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "a.png")]);
                    let slot = scene
                        .terrains_mut()
                        .add_loaded("Other.rveterrain".into(), Terrain::new(desc).unwrap());
                    assert_eq!(slot.unwrap(), f.slot);
                    f.state.scene = Some(scene);
                }
                "terrain" => f.state.scene = None,
                _ => {}
            }
            let before = f.state.scene.is_some().then(|| f.generator());
            let Status::Done {
                settings_error: Some(error),
                ..
            } = f.finish(case == "play")
            else {
                panic!("{case}")
            };
            assert!(error.contains("map.rvegeo was saved"), "{error}");
            f.area();
            assert_eq!(f.state.scene.is_some().then(|| f.generator()), before);
        }
    }

    #[test]
    fn cancelled_and_failed_imports_leave_no_files() {
        let mut f = Fixture::new("cancel");
        f.start(f.request()).unwrap();
        // The worker may already be writing; then the file appears and cancelling is refused.
        let cancelled = f.state.terrain_geo_import.cancel();
        assert!(!f.state.terrain_geo_import.cancel());
        assert_eq!(f.finish(false) == Status::Cancelled, cancelled);
        assert_eq!(f.written().is_empty(), cancelled);
        let _ = std::fs::remove_file(f.assets().join("map.rvegeo"));

        let (sender, _events) = mpsc::channel();
        let file = f.assets().join("map.rvegeo");
        let output = VirtualPath::parse("map.rvegeo").unwrap();
        let mut request = f.request();
        request.center = Some(fixtures::CENTER);
        let closed = AtomicBool::new(true);
        assert!(run(request, 1000.0, &file, &output, &closed, &sender).is_err());
        assert!(f.written().is_empty());

        std::fs::write(f.folder.join("a.tif"), b"damaged").unwrap();
        let before = f.generator();
        f.start(f.request()).unwrap();
        assert!(matches!(f.finish(false), Status::Failed(e) if e.contains("a.tif")));
        assert!(f.written().is_empty());
        assert_eq!(f.generator(), before);
    }

    #[test]
    fn an_existing_file_needs_confirmation() {
        let mut f = Fixture::new("overwrite");
        let file = f.assets().join("map.rvegeo");
        std::fs::write(&file, b"old").unwrap();
        assert!(f.start(f.request()).unwrap_err().contains("already exists"));
        assert_eq!(std::fs::read(&file).unwrap(), b"old");
        f.start(Request {
            overwrite: true,
            ..f.request()
        })
        .unwrap();
        assert!(matches!(f.finish(false), Status::Done { .. }));
        f.area();

        // A file that appears while the import runs is not replaced either.
        std::fs::write(&file, b"new").unwrap();
        let (sender, _events) = mpsc::channel();
        let output = VirtualPath::parse("map.rvegeo").unwrap();
        let closed = AtomicBool::new(false);
        let result = run(f.request(), 1000.0, &file, &output, &closed, &sender);
        assert!(result.err().unwrap().contains("already exists"));
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(f.written(), ["map.rvegeo"]);
    }

    #[test]
    fn invalid_requests_do_not_start() {
        let mut f = Fixture::new("guards");
        type Change = fn(&mut Request);
        let changes: [(&str, Change); 10] = [
            ("add GeoTIFF", |r| (r.heights, r.osm) = (Vec::new(), None)),
            ("center is required", |r| r.heights.clear()),
            ("absolute", |r| r.heights = vec!["a.tif".into()]),
            ("missing", |r| {
                r.osm = Some(r.heights[0].with_file_name("missing.osm"))
            }),
            ("size", |r| {
                (r.center, r.size_km) = (Some(fixtures::CENTER), Some(201.0));
            }),
            ("center.lat", |r| {
                r.center = Some(LatLon {
                    lat: 85.0,
                    lon: 0.0,
                });
            }),
            (".rvegeo", |r| r.output = "map.png".into()),
            ("traversal", |r| r.output = "../map.rvegeo".into()),
            ("absent", |r| r.output = "absent/map.rvegeo".into()),
            ("invalid Assets filename", |r| {
                r.output = "map:b.rvegeo".into()
            }),
        ];
        for (text, change) in changes {
            let mut request = f.request();
            change(&mut request);
            let error = f.start(request).unwrap_err();
            assert!(error.contains(text), "{text}: {error}");
        }
        f.state.terrain_generate.confirmation = Some(terrain_generate::Kind::Generate);
        assert!(f.start(f.request()).unwrap_err().contains("modal"));
        f.state.terrain_generate.confirmation = None;
        let document = f.scene().document().clone();
        let play = crate::play::PlaySession::start(&document, None, |_| Ok(String::new()));
        f.state.play = Some(play.unwrap());
        assert!(f.start(f.request()).unwrap_err().contains("Play"));
        f.state.play = None;
        f.start(f.request()).unwrap();
        assert!(
            f.start(f.request())
                .unwrap_err()
                .contains("already running")
        );
        f.finish(false);
    }

    #[test]
    fn default_size_follows_the_placement() {
        let grid = Grid {
            origin: [-8, -8],
            size: [16, 16],
        };
        let mut settings = GeneratorSettings::default();
        assert_eq!(default_size_km(&settings, grid, 1.0), 4.1);
        let mut geo = GeoSettings::new(VirtualPath::parse("a.rvegeo").unwrap());
        geo.scale = 0.25;
        geo.offset = [0.0, -1000.0];
        settings.geo = Some(Box::new(geo));
        assert_eq!(default_size_km(&settings, grid, 1.0), 18.4);
        settings.geo.as_mut().unwrap().scale = 0.01;
        assert_eq!(default_size_km(&settings, grid, 1.0), 200.0);
    }

    #[test]
    fn window_lists_files_once_and_finds_their_center() {
        let mut f = Fixture::new("form");
        let slot = f.slot;
        let mut form = Form::new(f.scene(), slot).unwrap();
        assert_eq!(
            (form.output.as_str(), form.size_km),
            ("Terrain.rvegeo", 1.0)
        );
        let file = f.folder.join("a.tif");
        form.add_heights(vec![file.clone(), file.clone()]);
        assert_eq!(form.heights, [file]);
        while form.waiting {
            form.poll();
            std::thread::yield_now();
        }
        assert!((form.center.lat - 43.35).abs() < 1e-9, "{:?}", form.center);
        assert!((form.center.lon - 42.45).abs() < 1e-9);
        form.add_heights((0..20).map(|i| PathBuf::from(format!("{i}.tif"))).collect());
        assert_eq!(form.heights.len(), MAX_HEIGHT_FILES);
        assert!(form.error.unwrap().contains("16"));
        // Files added later do not move a chosen place.
        assert!(!form.waiting);
    }
}
