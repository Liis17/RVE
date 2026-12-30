//! File events can represent thousands of our own writes. Reconcile their
//! contents on one worker and apply only to the document that was inspected.
use super::*;
use crate::terrain_edit::TerrainRegistryId;
use std::{collections::BTreeSet, thread::JoinHandle};

type Report = (AssetChanges, BTreeSet<u64>, BTreeSet<u64>);
struct Verification {
    registry: TerrainRegistryId,
    revision: u64,
    superseded_by_save: bool,
    thread: JoinHandle<Report>,
}

#[derive(Default)]
pub(super) struct Watch {
    running: Option<Verification>,
    queued: AssetChanges,
}
impl Watch {
    pub(super) fn before_save(&mut self) {
        // A successful Save can change the proof of disk contents without
        // changing the document revision. Never apply an earlier comparison
        // against our own journal moves or partially installed files.
        if let Some(task) = &mut self.running {
            task.superseded_by_save = true;
        }
    }

    pub(super) fn pending(&self) -> bool {
        self.running.is_some() || !self.queued.is_empty()
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(task) = self.running.take() {
            let _ = task.thread.join();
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
                .is_some_and(|task| task.thread.is_finished())
                && let Some(task) = self.terrain_watch.running.take()
            {
                let _ = task.thread.join();
            }
            return false;
        };
        if self
            .terrain_watch
            .running
            .as_ref()
            .is_some_and(|v| !v.thread.is_finished())
        {
            return false;
        }
        let changed = self.finish_terrain_verification(&root);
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
                Ok(thread) => {
                    self.terrain_watch.running = Some(Verification {
                        registry,
                        revision,
                        thread,
                        superseded_by_save: false,
                    })
                }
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

    fn finish_terrain_verification(&mut self, root: &Path) -> bool {
        let Some(task) = self.terrain_watch.running.take() else {
            return false;
        };
        let report = task.thread.join();
        let Some(scene) = &self.state.scene else {
            return false;
        };
        if scene.terrains().registry_id != task.registry {
            return false;
        }
        if task.superseded_by_save || task.revision != scene.revision() {
            self.terrain_watch.queued.rescan = true;
            return false;
        }
        match report {
            Ok(report) => {
                self.apply_terrain_report(root, report);
                true
            }
            Err(_) => {
                self.state
                    .log
                    .error("Terrain file verification worker stopped");
                self.terrain_watch.queued.rescan = true;
                false
            }
        }
    }

    fn apply_terrain_report(&mut self, root: &Path, (external, affected, derivatives): Report) {
        let Some(scene) = self.state.scene.as_mut() else {
            return;
        };
        self.state.terrain_generate.assets_changed(&external);
        if !affected.is_empty() && self.state.nav_bake.is_running() {
            // A dirty document keeps its revision on an external conflict.
            // Its worker may already have written the replacement sidecar.
            self.state.nav_bake.cancel();
            self.state
                .log
                .warn("Navigation bake cancelled because terrain sources changed");
        }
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

#[cfg(test)]
#[test]
fn terrain_verification_from_before_save_cannot_discard_undo() {
    let (files, mut app) = super::terrain_save::tests::editing();
    let root = files.assets.clone();
    let scene = app.state.scene.as_ref().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut snapshot = scene.terrains().clone();
    app.terrain_watch.running = Some(Verification {
        registry: snapshot.registry_id,
        revision: scene.revision(),
        superseded_by_save: false,
        thread: std::thread::spawn(move || {
            rx.recv().unwrap();
            // The old disk fingerprints now see the Save as an external edit.
            let report = snapshot.inspect_changes(
                &AssetChanges {
                    rescan: true,
                    ..Default::default()
                },
                &root,
            );
            assert_eq!(report.1, BTreeSet::from([0]));
            report
        }),
    });
    assert!(app.begin_terrain_save(AfterSave::Terrain).unwrap());
    let control = app.state.terrain_saving.as_ref().unwrap().clone();
    app.finish_terrain_save();
    assert!(control.committing() && !control.cancel());
    tx.send(()).unwrap();
    assert!(!app.finish_terrain_verification(&files.assets));
    assert!(app.terrain_watch.queued.rescan);
    assert!(app.poll_terrain_watch());
    assert!(app.finish_terrain_verification(&files.assets));
    assert!(app.state.scene.as_mut().unwrap().undo());
}

#[cfg(test)]
#[test]
fn terrain_external_conflict_cancels_navigation_even_if_dirty_document_keeps_revision() {
    use crate::terrain_brush::{Tool, tests::brush};
    use crate::terrain_edit::streaming_tests::SCENE;
    let (files, mut app) = super::terrain_save::tests::editing();
    let mut scene = files.open_as(&format!("[navigation]\ncell_size=1.0\n{SCENE}"));
    scene
        .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
        .unwrap();
    let revision = scene.revision();
    app.state.scene = Some(scene);
    crate::nav_bake::start(&mut app.state).unwrap();
    let source = files.chunk(engine_terrain::ChunkCoord::new(0, 0));
    let mut bytes = std::fs::read(&source).unwrap();
    bytes[0] ^= 1;
    std::fs::write(&source, &bytes).unwrap();
    let mut changes = AssetChanges::default();
    changes
        .directory_paths
        .insert(VirtualPath::parse("land.chunks").unwrap());
    app.apply_terrain_asset_changes(&changes);
    assert!(app.finish_terrain_verification(&files.assets));
    assert!(matches!(
        app.state.nav_bake.status(),
        crate::nav_bake::NavBakeStatus::Cancelled
    ));
    let scene = app.state.scene.as_ref().unwrap();
    assert_eq!(scene.revision(), revision);
    assert!(scene.can_undo() && scene.is_dirty());
    assert!(!files.assets.join("main.rvenav").exists());
}
