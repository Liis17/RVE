//! Editor-side scheduling for Steam Audio scene bakes.

use engine_audio::{
    AcousticBakeCancellation, AcousticBakeInputs, AcousticBakeSettings, BakedAcoustics,
    acoustic_bake_sidecar_path, bake_acoustics_to_file, read_baked_acoustics_file,
    snapshot_acoustic_bake_inputs,
};
use engine_scene::{AcousticMaterialAsset, World};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, atomic::Ordering as AtomicOrdering};

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum AcousticBakeStatus {
    #[default]
    Idle,
    UpToDate,
    Running(f32),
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
    fn on_save(&mut self, can_bake: bool, up_to_date: bool) -> ScheduleAction {
        if !can_bake || up_to_date {
            return self.invalidate();
        }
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

pub(crate) struct BakeRequest {
    pub scene_path: PathBuf,
    pub library_path: PathBuf,
    pub inputs: AcousticBakeInputs,
    pub up_to_date: bool,
}

enum WorkerEvent {
    Progress(u64, f32),
    Finished(u64, Result<bool, String>),
}

pub(crate) struct AcousticBakeManager {
    scheduler: BakeScheduler,
    sender: Sender<WorkerEvent>,
    receiver: Receiver<WorkerEvent>,
    active_cancellation: Option<AcousticBakeCancellation>,
    current_generation: Arc<AtomicU64>,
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
            status: AcousticBakeStatus::Idle,
        }
    }
}

impl AcousticBakeManager {
    pub(crate) fn status(&self) -> &AcousticBakeStatus {
        &self.status
    }

    pub(crate) fn is_running(&self) -> bool {
        self.scheduler.running.is_some()
    }

    pub(crate) fn set_unavailable(&mut self, reason: String) {
        let action = self.scheduler.on_save(false, false);
        self.apply_action(action);
        self.status = AcousticBakeStatus::Unavailable(reason);
    }

    pub(crate) fn schedule_after_save(&mut self, request: Result<BakeRequest, String>) {
        let request = match request {
            Ok(request) => request,
            Err(reason) => {
                self.set_unavailable(reason);
                return;
            }
        };
        let action = self.scheduler.on_save(true, request.up_to_date);
        match action {
            ScheduleAction::None if request.up_to_date => {
                self.status = AcousticBakeStatus::UpToDate;
            }
            ScheduleAction::None => {}
            ScheduleAction::Cancel => {
                self.apply_action(action);
                self.status = AcousticBakeStatus::UpToDate;
            }
            ScheduleAction::Start { .. } => self.start(request, action),
        }
    }

    pub(crate) fn start_manual(
        &mut self,
        request: Result<BakeRequest, String>,
    ) -> Result<(), String> {
        let request = request?;
        let action = self.scheduler.start_manual(true)?;
        self.start(request, action);
        Ok(())
    }

    pub(crate) fn cancel(&mut self) {
        let action = self.scheduler.cancel();
        if action != ScheduleAction::None {
            self.apply_action(action);
            self.status = AcousticBakeStatus::Cancelled;
        }
    }

    pub(crate) fn reset(&mut self) {
        let action = self.scheduler.cancel();
        self.apply_action(action);
        self.status = AcousticBakeStatus::Idle;
    }

    pub(crate) fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            match self.receiver.try_recv() {
                Ok(WorkerEvent::Progress(generation, progress)) => {
                    if self.scheduler.running == Some(generation) {
                        self.status = AcousticBakeStatus::Running(progress.clamp(0.0, 1.0));
                        changed = true;
                    }
                }
                Ok(WorkerEvent::Finished(generation, result)) => {
                    if self.scheduler.finish(generation) {
                        self.active_cancellation = None;
                        self.status = match result {
                            Ok(true) => AcousticBakeStatus::Succeeded,
                            Ok(false) => AcousticBakeStatus::Cancelled,
                            Err(error) => AcousticBakeStatus::Failed(error),
                        };
                        changed = true;
                    }
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        changed
    }

    fn start(&mut self, request: BakeRequest, action: ScheduleAction) {
        let ScheduleAction::Start {
            generation,
            cancel_previous,
        } = action
        else {
            return;
        };
        if cancel_previous && let Some(previous) = self.active_cancellation.take() {
            previous.cancel();
        }
        self.current_generation.store(generation, Ordering::Release);
        let cancellation = AcousticBakeCancellation::new();
        self.active_cancellation = Some(cancellation.clone());
        self.status = AcousticBakeStatus::Running(0.0);

        let sender = self.sender.clone();
        let current_generation = Arc::clone(&self.current_generation);
        let spawn = std::thread::Builder::new()
            .name("rve-acoustic-bake".to_owned())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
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
                }))
                .unwrap_or_else(|_| Err("Steam Audio bake worker panicked".to_owned()));
                let _ = sender.send(WorkerEvent::Finished(generation, result));
            });
        if let Err(error) = spawn {
            self.scheduler.finish(generation);
            self.active_cancellation = None;
            self.status = AcousticBakeStatus::Failed(format!(
                "could not start Steam Audio bake worker: {error}"
            ));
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
    let input_hash = inputs.input_hash();
    let up_to_date = acoustic_bake_sidecar_path(&scene_path)
        .and_then(|path| read_baked_acoustics_file(&path).ok())
        .is_some_and(|bytes| BakedAcoustics::decode(&bytes, input_hash).is_ok());
    Ok(BakeRequest {
        scene_path,
        library_path,
        inputs,
        up_to_date,
    })
}

#[cfg(test)]
mod tests {
    use super::{BakeScheduler, ScheduleAction};

    #[test]
    fn stale_save_starts_and_a_new_save_cancels_and_restarts() {
        let mut scheduler = BakeScheduler::default();
        let first = scheduler.on_save(true, false);
        let ScheduleAction::Start {
            generation: first_generation,
            cancel_previous: false,
        } = first
        else {
            panic!("first stale save should start a bake");
        };
        assert_eq!(
            scheduler.on_save(true, false),
            ScheduleAction::Start {
                generation: first_generation.wrapping_add(1),
                cancel_previous: true,
            }
        );
    }

    #[test]
    fn current_data_and_missing_library_do_not_start_a_job() {
        let mut scheduler = BakeScheduler::default();
        assert_eq!(scheduler.on_save(true, true), ScheduleAction::None);
        assert_eq!(scheduler.on_save(false, false), ScheduleAction::None);
        assert_eq!(scheduler.running, None);
    }

    #[test]
    fn a_save_without_a_library_cancels_an_active_job_without_restarting() {
        let mut scheduler = BakeScheduler::default();
        assert!(matches!(
            scheduler.on_save(true, false),
            ScheduleAction::Start { .. }
        ));
        assert_eq!(scheduler.on_save(false, false), ScheduleAction::Cancel);
        assert_eq!(scheduler.running, None);
    }

    #[test]
    fn stale_worker_completion_does_not_finish_the_new_generation() {
        let mut scheduler = BakeScheduler::default();
        let ScheduleAction::Start {
            generation: first, ..
        } = scheduler.on_save(true, false)
        else {
            unreachable!();
        };
        let ScheduleAction::Start {
            generation: second, ..
        } = scheduler.on_save(true, false)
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
}
