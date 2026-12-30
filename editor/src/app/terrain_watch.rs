//! File events can represent thousands of our own writes. Reconcile their
//! contents on one worker and apply only to the document that was inspected.
use super::*;
use crate::terrain_edit::TerrainRegistryId;
use std::{collections::BTreeSet, thread::JoinHandle};

type Report = (AssetChanges, BTreeSet<u64>, BTreeSet<u64>);
#[derive(Default)]
pub(super) struct Watch {
    running: Option<(TerrainRegistryId, u64, JoinHandle<Report>)>,
    queued: AssetChanges,
}
impl Watch {
    pub(super) fn pending(&self) -> bool {
        self.running.is_some() || !self.queued.is_empty()
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((_, _, task)) = self.running.take() {
            let _ = task.join();
        }
    }
}

impl EditorApp {
    pub(super) fn apply_terrain_asset_changes(&mut self, changes: &AssetChanges) {
        let Some(scene) = self.state.scene.as_ref() else {
            return;
        };
        if scene.terrains().iter().next().is_none() {
            return;
        }
        self.terrain_watch.queued.extend(changes.clone());
        self.poll_terrain_watch();
    }

    pub(super) fn poll_terrain_watch(&mut self) -> bool {
        if !self.terrain_watch.pending() || self.terrain_writer.is_some() || self.state.is_playing()
        {
            return false;
        }
        let Some(root) = self.assets_root() else {
            self.terrain_watch.queued = Default::default();
            if self
                .terrain_watch
                .running
                .as_ref()
                .is_some_and(|(_, _, job)| job.is_finished())
                && let Some((_, _, job)) = self.terrain_watch.running.take()
            {
                let _ = job.join();
            }
            return false;
        };
        let mut changed = false;
        if let Some((_, _, task)) = &self.terrain_watch.running {
            if !task.is_finished() {
                return false;
            }
            let (registry, revision, task) = self.terrain_watch.running.take().unwrap();
            if let Some(scene) = self.state.scene.as_ref()
                && registry == scene.terrains().registry_id
            {
                if revision != scene.revision() {
                    self.terrain_watch.queued.rescan = true;
                } else if let Ok(report) = task.join() {
                    self.apply_terrain_report(&root, report);
                    changed = true;
                } else {
                    self.state
                        .log
                        .error("Terrain file verification worker stopped");
                    self.terrain_watch.queued.rescan = true;
                }
            }
        }
        let changes = std::mem::take(&mut self.terrain_watch.queued);
        if changes.is_empty() {
            return changed;
        }
        let Some(scene) = self.state.scene.as_ref() else {
            return changed;
        };
        let registry = scene.terrains().registry_id;
        let revision = scene.revision();
        let mut snapshot = scene.terrains().clone();
        if snapshot.watch_in_background(&changes) {
            match std::thread::Builder::new()
                .name("rve-terrain-verify".into())
                .spawn(move || snapshot.inspect_changes(&changes, &root))
            {
                Ok(task) => self.terrain_watch.running = Some((registry, revision, task)),
                Err(e) => {
                    self.state
                        .log
                        .error(format!("Terrain file verification: {e}"));
                    self.terrain_watch.queued.rescan = true;
                }
            }
        } else {
            self.apply_terrain_report(&root, snapshot.inspect_changes(&changes, &root));
        }
        true
    }

    fn apply_terrain_report(&mut self, root: &Path, (external, affected, derivatives): Report) {
        let Some(scene) = self.state.scene.as_mut() else {
            return;
        };
        self.state.terrain_generate.assets_changed(&external);
        scene.terrains_mut().invalidate_derivatives(&derivatives);
        for warning in scene.reload_terrain_generators(&external, root) {
            self.state.log.push(LogLevel::Warn, warning);
        }

        for slot in affected {
            let Some(entry) = scene.terrains().by_slot(slot) else {
                continue;
            };
            if entry.is_dirty() {
                let name = entry.path().to_owned();
                scene
                    .terrains_mut()
                    .invalidate_derivatives(&BTreeSet::from([slot]));
                self.state.log.push(
                    LogLevel::Warn,
                    format!(
                        "{}: тирейн изменён на диске, но содержит несохранённые правки",
                        name
                    ),
                );
                continue;
            }
            let path = entry.path().to_owned();
            match scene.reload_terrain_from_disk(slot, root) {
                Ok(()) => {
                    if self.state.terrain_generate.is_open(slot) {
                        self.state.terrain_generate.close();
                    }
                    self.state.log.push(
                        LogLevel::Warn,
                        format!("{path}: тирейн перечитан, история отмены очищена"),
                    );
                }
                Err(error) => self.state.log.error(error),
            }
        }
    }
}
