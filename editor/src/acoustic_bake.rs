//! Editor-side scheduling for Steam Audio scene bakes.

use engine_audio::{
    AcousticBakeCancellation, AcousticBakeInputs, AcousticBakeSettings, acoustic_bake_sidecar_path,
    bake_acoustics_to_file, baked_acoustics_file_is_current, baked_acoustics_file_is_outdated,
    snapshot_acoustic_bake_inputs,
};
use engine_scene::{AcousticMaterialAsset, World};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, atomic::Ordering as AtomicOrdering};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum AcousticBakeStatus {
    #[default]
    Idle,
    UpToDate,
    Running(f32),
    Cancelling,
    Succeeded,
    Cancelled,
    Failed(String),
    Unavailable(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ScheduleAction {
    None,
    Cancel,
    Start {
        generation: u64,
        cancel_previous: bool,
    },
}

/// Pure generation tracker so save/restart decisions can be tested without Steam Audio.
#[derive(Default)]
struct BakeScheduler {
    generation: u64,
    running: Option<u64>,
}

impl BakeScheduler {
    fn on_save(&mut self, can_bake: bool) -> ScheduleAction {
        if !can_bake {
            return self.invalidate();
        }
        self.start()
    }

    fn on_material_saved(&mut self) -> ScheduleAction {
        self.start()
    }

    fn start_manual(&mut self, can_bake: bool) -> Result<ScheduleAction, String> {
        if !can_bake {
            return Err("Steam Audio bake is unavailable for the current scene".to_owned());
        }
        Ok(self.start())
    }

    fn finish(&mut self, generation: u64) -> bool {
        if self.running == Some(generation) {
            self.running = None;
            true
        } else {
            false
        }
    }

    fn cancel(&mut self) -> ScheduleAction {
        self.invalidate()
    }

    fn invalidate(&mut self) -> ScheduleAction {
        if self.running.take().is_some() {
            self.generation = self.generation.wrapping_add(1);
            ScheduleAction::Cancel
        } else {
            ScheduleAction::None
        }
    }

    fn start(&mut self) -> ScheduleAction {
        let cancel_previous = self.running.is_some();
        self.generation = self.generation.wrapping_add(1);
        self.running = Some(self.generation);
        ScheduleAction::Start {
            generation: self.generation,
            cancel_previous,
        }
    }
}

type SidecarFreshnessCheck = dyn Fn(&std::path::Path, [u8; 32]) -> bool + Send;

pub(crate) struct BakeRequest {
    pub scene_path: PathBuf,
    pub library_path: PathBuf,
    pub inputs: AcousticBakeInputs,
    sidecar_is_current: Box<SidecarFreshnessCheck>,
}

impl BakeRequest {
    fn is_up_to_date(&self) -> bool {
        let Some(path) = acoustic_bake_sidecar_path(&self.scene_path) else {
            return false;
        };
        (self.sidecar_is_current)(&path, self.inputs.input_hash())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BakeOutcome {
    Succeeded,
    Cancelled,
    UpToDate,
}

enum WorkerEvent {
    Progress(u64, f32),
    Finished(u64, Result<BakeOutcome, String>),
}

pub(crate) struct AcousticBakeManager {
    scheduler: BakeScheduler,
    sender: Sender<WorkerEvent>,
    receiver: Receiver<WorkerEvent>,
    active_cancellation: Option<AcousticBakeCancellation>,
    current_generation: Arc<AtomicU64>,
    active_workers: usize,
    status_after_workers: Option<AcousticBakeStatus>,
    status: AcousticBakeStatus,
}

impl Default for AcousticBakeManager {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            scheduler: BakeScheduler::default(),
            sender,
            receiver,
            active_cancellation: None,
            current_generation: Arc::new(AtomicU64::new(0)),
            active_workers: 0,
            status_after_workers: None,
            status: AcousticBakeStatus::Idle,
        }
    }
}

impl AcousticBakeManager {
    pub(crate) fn status(&self) -> &AcousticBakeStatus {
        &self.status
    }

    pub(crate) fn is_running(&self) -> bool {
        self.active_workers > 0
    }

    #[cfg(test)]
    pub(crate) fn mark_running_for_test(&mut self) -> u64 {
        let ScheduleAction::Start { generation, .. } = self.scheduler.start() else {
            unreachable!();
        };
        self.current_generation.store(generation, Ordering::Release);
        self.active_workers += 1;
        self.status = AcousticBakeStatus::Running(0.0);
        generation
    }

    #[cfg(test)]
    pub(crate) fn finish_worker_for_test(&self, generation: u64) {
        self.sender
            .send(WorkerEvent::Finished(
                generation,
                Ok(BakeOutcome::Cancelled),
            ))
            .unwrap();
    }

    pub(crate) fn set_unavailable(&mut self, reason: String) {
        let action = self.scheduler.on_save(false);
        self.apply_action(action);
        self.settle_after_workers(AcousticBakeStatus::Unavailable(reason));
    }

    pub(crate) fn schedule_after_save(&mut self, request: Result<BakeRequest, String>) {
        let request = match request {
            Ok(request) => request,
            Err(reason) => {
                self.set_unavailable(reason);
                return;
            }
        };
        let action = self.scheduler.on_save(true);
        self.start(request, action, true);
    }

    pub(crate) fn schedule_after_material_save(
        &mut self,
        prepare_request: impl FnOnce() -> Result<BakeRequest, String>,
    ) {
        let action = self.scheduler.on_material_saved();
        if let ScheduleAction::Start {
            generation,
            cancel_previous,
        } = action
        {
            self.current_generation.store(generation, Ordering::Release);
            if cancel_previous && let Some(previous) = self.active_cancellation.take() {
                previous.cancel();
            }
        }
        match prepare_request() {
            Ok(request) => self.start(request, action, true),
            Err(reason) => {
                let action = self.scheduler.cancel();
                self.apply_action(action);
                self.settle_after_workers(AcousticBakeStatus::Unavailable(reason));
            }
        }
    }

    pub(crate) fn start_manual(
        &mut self,
        request: Result<BakeRequest, String>,
    ) -> Result<(), String> {
        let request = request?;
        let action = self.scheduler.start_manual(true)?;
        self.start(request, action, false);
        Ok(())
    }

    pub(crate) fn cancel(&mut self) {
        let action = self.scheduler.cancel();
        if action != ScheduleAction::None {
            self.apply_action(action);
            self.settle_after_workers(AcousticBakeStatus::Cancelled);
        }
    }

    pub(crate) fn reset(&mut self) {
        let action = self.scheduler.cancel();
        self.apply_action(action);
        self.settle_after_workers(AcousticBakeStatus::Idle);
    }

    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(event) = self.receiver.try_recv() {
            changed |= self.handle_worker_event(event);
        }
        changed
    }

    fn handle_worker_event(&mut self, event: WorkerEvent) -> bool {
        match event {
            WorkerEvent::Progress(generation, progress) => {
                if self.scheduler.running == Some(generation) {
                    self.status = AcousticBakeStatus::Running(progress.clamp(0.0, 1.0));
                    true
                } else {
                    false
                }
            }
            WorkerEvent::Finished(generation, result) => {
                self.active_workers = self.active_workers.saturating_sub(1);
                if self.scheduler.finish(generation) {
                    self.active_cancellation = None;
                    let status = match result {
                        Ok(BakeOutcome::Succeeded) => AcousticBakeStatus::Succeeded,
                        Ok(BakeOutcome::Cancelled) => AcousticBakeStatus::Cancelled,
                        Ok(BakeOutcome::UpToDate) => AcousticBakeStatus::UpToDate,
                        Err(error) => AcousticBakeStatus::Failed(error),
                    };
                    self.settle_after_workers(status);
                    true
                } else if self.active_workers == 0
                    && matches!(self.status, AcousticBakeStatus::Cancelling)
                {
                    self.status = self
                        .status_after_workers
                        .take()
                        .unwrap_or(AcousticBakeStatus::Cancelled);
                    true
                } else {
                    false
                }
            }
        }
    }

    fn start(&mut self, request: BakeRequest, action: ScheduleAction, check_freshness: bool) {
        let ScheduleAction::Start {
            generation,
            cancel_previous,
        } = action
        else {
            return;
        };
        self.status_after_workers = None;
        if cancel_previous && let Some(previous) = self.active_cancellation.take() {
            previous.cancel();
        }
        self.current_generation.store(generation, Ordering::Release);
        let cancellation = AcousticBakeCancellation::new();
        self.active_cancellation = Some(cancellation.clone());
        self.status = AcousticBakeStatus::Running(0.0);
        self.active_workers += 1;

        let sender = self.sender.clone();
        let current_generation = Arc::clone(&self.current_generation);
        let spawn = std::thread::Builder::new()
            .name("rve-acoustic-bake".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    if check_freshness && request.is_up_to_date() {
                        Ok(BakeOutcome::UpToDate)
                    } else {
                        bake_acoustics_to_file(
                            &request.scene_path,
                            &request.library_path,
                            &request.inputs,
                            &cancellation,
                            |progress| {
                                let _ = sender.send(WorkerEvent::Progress(generation, progress));
                            },
                            || current_generation.load(AtomicOrdering::Acquire) == generation,
                        )
                        .map(|baked| {
                            if baked {
                                BakeOutcome::Succeeded
                            } else {
                                BakeOutcome::Cancelled
                            }
                        })
                    }
                }))
                .unwrap_or_else(|_| Err("Steam Audio bake worker panicked".to_owned()));
                let _ = sender.send(WorkerEvent::Finished(generation, result));
            });
        if let Err(error) = spawn {
            self.scheduler.finish(generation);
            self.active_cancellation = None;
            self.active_workers = self.active_workers.saturating_sub(1);
            let failure = AcousticBakeStatus::Failed(format!(
                "could not start Steam Audio bake worker: {error}"
            ));
            self.settle_after_workers(failure);
        }
    }

    fn settle_after_workers(&mut self, status: AcousticBakeStatus) {
        if self.active_workers > 0 {
            self.status_after_workers = Some(status);
            self.status = AcousticBakeStatus::Cancelling;
        } else {
            self.status_after_workers = None;
            self.status = status;
        }
    }

    fn apply_action(&mut self, action: ScheduleAction) {
        if action == ScheduleAction::Cancel {
            if let Some(cancellation) = self.active_cancellation.take() {
                cancellation.cancel();
            }
            self.current_generation
                .store(self.scheduler.generation, Ordering::Release);
        }
    }
}

impl Drop for AcousticBakeManager {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) fn unavailable_reason(state: &crate::state::EditorState) -> Option<String> {
    let Some(project) = state.project.as_ref() else {
        return Some("Open a project before baking acoustic data".to_owned());
    };
    let Some(scene) = state.scene.as_ref() else {
        return Some("Open a scene before baking acoustic data".to_owned());
    };
    if scene.path().is_none() {
        return Some("Save the scene before baking acoustic data".to_owned());
    }
    let library = match project
        .settings
        .audio
        .steam_audio_library_path(&project.root)
    {
        Ok(Some(path)) => path,
        Ok(None) => return Some("Steam Audio library path is not configured".to_owned()),
        Err(error) => return Some(error),
    };
    if !library.is_file() {
        return Some(format!(
            "Steam Audio library was not found at {}",
            library.display()
        ));
    }
    let inactive = scene.inactive_in_hierarchy();
    if !scene
        .view()
        .objects
        .iter()
        .any(|object| object.acoustic_probes.is_some() && !inactive.contains(&object.id))
    {
        return Some("Scene has no active acoustic probe volume".to_owned());
    }
    None
}

pub(crate) fn prepare_request(state: &crate::state::EditorState) -> Result<BakeRequest, String> {
    prepare_request_with_sidecar_check(state, |scene_path, input_hash| {
        baked_acoustics_file_is_current(scene_path, input_hash).unwrap_or(false)
    })
}

fn prepare_request_with_sidecar_check(
    state: &crate::state::EditorState,
    sidecar_is_current: impl Fn(&std::path::Path, [u8; 32]) -> bool + Send + 'static,
) -> Result<BakeRequest, String> {
    let project = state
        .project
        .as_ref()
        .ok_or_else(|| "open a project before baking acoustic data".to_owned())?;
    let scene = state
        .scene
        .as_ref()
        .ok_or_else(|| "open a scene before baking acoustic data".to_owned())?;
    let scene_path = scene
        .path()
        .ok_or_else(|| "save the scene before baking acoustic data".to_owned())?;
    if !scene_path
        .as_str()
        .to_ascii_lowercase()
        .ends_with(".rvescene")
    {
        return Err("acoustic baking requires a .rvescene file".to_owned());
    }
    let scene_path = project
        .assets_dir
        .resolve(scene_path.as_str())
        .map_err(|error| error.to_string())?;
    let library_path = project
        .settings
        .audio
        .steam_audio_library_path(&project.root)?
        .ok_or_else(|| "Steam Audio library path is not configured".to_owned())?;
    if !library_path.is_file() {
        return Err(format!(
            "Steam Audio library was not found at {}",
            library_path.display()
        ));
    }
    let world = World::from_document(scene.view()).map_err(|error| error.to_string())?;
    let inputs = snapshot_acoustic_bake_inputs(
        &world,
        AcousticBakeSettings {
            acoustic_group_margin: project
                .settings
                .audio
                .acoustic_group_margin
                .unwrap_or(engine_audio::DEFAULT_ACOUSTIC_GROUP_MARGIN),
        },
        |path| {
            let source = project.read_text(path)?;
            AcousticMaterialAsset::parse(path, &source).map_err(|error| error.to_string())
        },
    )?;
    if inputs.probes.is_empty() {
        return Err("scene has no active acoustic probe volume".to_owned());
    }
    Ok(BakeRequest {
        scene_path,
        library_path,
        inputs,
        sidecar_is_current: Box::new(sidecar_is_current),
    })
}

/// Play warning for a bake of an older format, which gives way to real-time reverb.
pub(crate) fn outdated_warning(state: &crate::state::EditorState) -> Option<String> {
    let scene = state.scene.as_ref()?.path()?;
    let file = state
        .project
        .as_ref()?
        .assets_dir
        .resolve(scene.as_str())
        .ok()?;
    let sidecar = acoustic_bake_sidecar_path(&file)?;
    baked_acoustics_file_is_outdated(&sidecar).then(|| {
        format!(
            "{}: the acoustic bake has an old format and is not used; bake the scene acoustics again",
            sidecar.display()
        )
    })
}

pub(crate) fn scene_uses_acoustic_material(state: &crate::state::EditorState, path: &str) -> bool {
    let path = path.trim_start_matches('/');
    state.scene.as_ref().is_some_and(|scene| {
        scene.view().objects.iter().any(|object| {
            object
                .acoustic_shape
                .as_ref()
                .and_then(|shape| shape.material.as_ref())
                .is_some_and(|material| material.as_str().trim_start_matches('/') == path)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::{
        BakeScheduler, ScheduleAction, outdated_warning, prepare_request,
        prepare_request_with_sidecar_check,
    };
    use crate::project::OpenProject;
    use crate::scene_edit::{EditorScene, no_prefabs};
    use crate::state::EditorState;
    use engine_audio::{AcousticBakeStateKey, BakedAcoustics, BakedProbeBatch};
    use engine_files::VirtualPath;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc;
    use std::thread;

    struct TemporaryProject(PathBuf);

    impl TemporaryProject {
        fn new() -> (Self, EditorState) {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let parent = std::env::temp_dir().join(format!(
                "rve-editor-acoustic-bake-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let root = parent.join("Fixture");
            std::fs::create_dir_all(root.join("Assets")).unwrap();
            std::fs::create_dir_all(root.join("Engine")).unwrap();
            std::fs::write(
                root.join("project.rveproject"),
                "id = \"fixture\"\nname = \"Fixture\"\nversion = \"1\"\n\n[[scenes]]\npath = \"/scenes/main.rvescene\"\nenabled = true\n",
            )
            .unwrap();
            std::fs::write(root.join("Engine/phonon.dll"), b"fixture").unwrap();
            let mut project = OpenProject::open(&root).unwrap();
            project.settings.audio.steam_audio_windows = Some("Engine/phonon.dll".to_owned());
            project.settings.audio.steam_audio_macos = Some("Engine/phonon.dll".to_owned());

            let mut state = EditorState::new(None);
            state.project = Some(project);
            state.scene = Some(
                EditorScene::parse(
                    VirtualPath::parse("scenes/main.rvescene").unwrap(),
                    "[[objects]]\nid = \"camera\"\n[objects.camera]\n\n[[objects]]\nid = \"probe\"\n[objects.acoustic_probes]\nhalf_extents = [1.0, 1.0, 1.0]\nspacing = 1.0\nheight = 1.0\n",
                    no_prefabs(),
                )
                .unwrap(),
            );
            (Self(parent), state)
        }
    }

    impl Drop for TemporaryProject {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn preparing_a_request_defers_sidecar_read_until_the_worker() {
        let (temporary_project, state) = TemporaryProject::new();
        let calling_thread = thread::current().id();
        let (checked_tx, checked_rx) = mpsc::channel();
        let request = prepare_request_with_sidecar_check(&state, move |path, _input_hash| {
            checked_tx
                .send((thread::current().id(), path.to_owned()))
                .unwrap();
            true
        })
        .unwrap();

        assert!(
            checked_rx.try_recv().is_err(),
            "sidecar freshness was read while preparing the request"
        );

        let worker = thread::spawn(move || {
            let id = thread::current().id();
            (id, request.is_up_to_date())
        });
        let (worker_thread, is_up_to_date) = worker.join().unwrap();
        assert!(is_up_to_date);
        let (reader_thread, path) = checked_rx.recv().unwrap();
        assert_eq!(reader_thread, worker_thread);
        assert_ne!(reader_thread, calling_thread);
        assert_eq!(
            path,
            temporary_project
                .0
                .join("Fixture/Assets/scenes/main.rveacoustics")
        );
        drop(state);
        drop(temporary_project);
    }

    #[test]
    fn production_sidecar_check_accepts_an_encoded_current_sidecar() {
        let (temporary_project, state) = TemporaryProject::new();
        let request = prepare_request(&state).unwrap();
        let sidecar_path = super::acoustic_bake_sidecar_path(&request.scene_path).unwrap();
        let sidecar = BakedAcoustics::new(
            request.inputs.input_hash(),
            vec![BakedProbeBatch {
                state_key: AcousticBakeStateKey::from_bytes([7; 32]),
                origin: [0; 3],
                data: vec![1, 2, 3],
            }],
        )
        .unwrap()
        .encode()
        .unwrap();
        std::fs::create_dir_all(sidecar_path.parent().unwrap()).unwrap();
        assert_eq!(outdated_warning(&state), None);
        let mut old = sidecar.clone();
        old[8] = 1;
        std::fs::write(&sidecar_path, &old).unwrap();
        assert!(!request.is_up_to_date());
        assert!(
            outdated_warning(&state)
                .unwrap()
                .contains("main.rveacoustics")
        );
        std::fs::write(sidecar_path, sidecar).unwrap();
        assert_eq!(outdated_warning(&state), None);

        let mut manager = super::AcousticBakeManager::default();
        manager.schedule_after_save(Ok(request));
        let event = manager
            .receiver
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        assert!(manager.handle_worker_event(event));
        assert_eq!(manager.status(), &super::AcousticBakeStatus::UpToDate);
        assert!(!manager.is_running());

        drop(state);
        drop(temporary_project);
    }

    #[test]
    fn stale_save_starts_and_a_new_save_cancels_and_restarts() {
        let mut scheduler = BakeScheduler::default();
        let first = scheduler.on_save(true);
        let ScheduleAction::Start {
            generation: first_generation,
            cancel_previous: false,
        } = first
        else {
            panic!("first stale save should start a bake");
        };
        assert_eq!(
            scheduler.on_save(true),
            ScheduleAction::Start {
                generation: first_generation.wrapping_add(1),
                cancel_previous: true,
            }
        );
    }

    #[test]
    fn a_missing_library_does_not_start_a_job() {
        let mut scheduler = BakeScheduler::default();
        assert_eq!(scheduler.on_save(false), ScheduleAction::None);
        assert_eq!(scheduler.running, None);
    }

    #[test]
    fn a_save_without_a_library_cancels_an_active_job_without_restarting() {
        let mut scheduler = BakeScheduler::default();
        assert!(matches!(
            scheduler.on_save(true),
            ScheduleAction::Start { .. }
        ));
        assert_eq!(scheduler.on_save(false), ScheduleAction::Cancel);
        assert_eq!(scheduler.running, None);
    }

    #[test]
    fn saving_a_used_acoustic_material_restarts_the_current_generation() {
        let mut scheduler = BakeScheduler::default();
        let ScheduleAction::Start {
            generation: first_generation,
            ..
        } = scheduler.on_save(true)
        else {
            unreachable!();
        };

        let ScheduleAction::Start {
            generation: next_generation,
            cancel_previous,
        } = scheduler.on_material_saved()
        else {
            panic!("a material save must schedule a replacement bake");
        };

        assert!(cancel_previous);
        assert_eq!(next_generation, first_generation.wrapping_add(1));
        assert!(!scheduler.finish(first_generation));
        assert!(scheduler.finish(next_generation));
    }

    #[test]
    fn stale_worker_completion_does_not_finish_the_new_generation() {
        let mut scheduler = BakeScheduler::default();
        let ScheduleAction::Start {
            generation: first, ..
        } = scheduler.on_save(true)
        else {
            unreachable!();
        };
        let ScheduleAction::Start {
            generation: second, ..
        } = scheduler.on_save(true)
        else {
            unreachable!();
        };
        assert!(!scheduler.finish(first));
        assert!(scheduler.finish(second));
        assert_eq!(scheduler.running, None);
    }

    #[test]
    fn manager_keeps_worker_errors_as_editor_status() {
        let mut manager = super::AcousticBakeManager::default();
        let ScheduleAction::Start { generation, .. } =
            manager.scheduler.start_manual(true).unwrap()
        else {
            unreachable!();
        };
        manager.status = super::AcousticBakeStatus::Running(0.5);
        manager
            .sender
            .send(super::WorkerEvent::Finished(
                generation,
                Err("native bake failed".to_owned()),
            ))
            .unwrap();

        assert!(manager.poll());
        assert_eq!(
            manager.status(),
            &super::AcousticBakeStatus::Failed("native bake failed".to_owned())
        );
    }

    #[test]
    fn cancellation_and_reset_wait_for_the_blocked_worker_completion() {
        let mut manager = super::AcousticBakeManager::default();
        let generation = manager.mark_running_for_test();
        let sender = manager.sender.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            sender
                .send(super::WorkerEvent::Finished(
                    generation,
                    Ok(super::BakeOutcome::Cancelled),
                ))
                .unwrap();
        });
        started_rx.recv().unwrap();

        manager.cancel();
        let cancel_status = manager.status() == &super::AcousticBakeStatus::Cancelling;
        let running_after_cancel = manager.is_running();
        manager.reset();
        let reset_status = manager.status() == &super::AcousticBakeStatus::Cancelling;
        let running_after_reset = manager.is_running();

        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert!(cancel_status);
        assert!(running_after_cancel);
        assert!(reset_status);
        assert!(running_after_reset);
        assert!(manager.poll());
        assert_eq!(manager.status(), &super::AcousticBakeStatus::Idle);
        assert!(!manager.is_running());
    }
}
