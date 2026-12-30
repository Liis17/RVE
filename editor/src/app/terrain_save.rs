//! An editor action can depend on a terrain transaction. Keep its continuation
//! (and MCP reply) here until all of the journals have been settled.
use super::*;
use crate::terrain_edit::{EditorTerrains, SaveControl};
use engine_mcp::{ToolCall, ToolResult};

pub(super) enum AfterSave {
    Document(VirtualPath),
    Play,
    Terrain,
}
type Saved = (EditorTerrains, Result<(), String>);
pub(super) struct PendingSave {
    thread: Option<std::thread::JoinHandle<Saved>>,
    control: Arc<SaveControl>,
    after: AfterSave,
    pub then: Option<Box<Action>>,
    request: Option<Arc<ToolCall>>,
    revision: u64,
}
impl Drop for PendingSave {
    fn drop(&mut self) {
        if let Some(thread) = self.thread.take() {
            self.control.cancel();
            // Shutdown must not detach a writer which has passed its commit point.
            let _ = thread.join();
        }
    }
}
impl EditorApp {
    pub(crate) fn attach_save_call(&mut self, call: Option<Arc<ToolCall>>) {
        self.mcp_save_call = call;
    }
    pub(crate) fn save_call_pending(&self, call: &Arc<ToolCall>) -> bool {
        self.terrain_writer
            .as_ref()
            .and_then(|job| job.request.as_ref())
            .is_some_and(|r| Arc::ptr_eq(call, r))
    }
    pub(super) fn begin_terrain_save(&mut self, after: AfterSave) -> Result<bool, String> {
        if self.terrain_writer.is_some() {
            return Err("a terrain Save is already running".into());
        }
        // Actions and MCP can run before the normal watcher drain in update.
        // Account for queued and debounced events without waiting on the UI.
        self.drain_asset_events(Instant::now());
        let pending = self.terrain_sources_pending();
        let Some(scene) = self.state.scene.as_mut() else {
            return Ok(false);
        };
        scene.commit_terrain_stroke();
        if pending {
            // A lost or still pending event invalidates the previous disk proof.
            for e in scene.terrains_mut().iter_mut() {
                e.recheck_sources();
            }
        }
        if !scene.terrains().iter().any(|e| e.needs_save()) {
            return Ok(false);
        }
        let root = self
            .state
            .project
            .as_ref()
            .ok_or("project is not open")?
            .assets_dir
            .root()
            .to_owned();
        let request = self.mcp_save_call.clone();
        let control = Arc::new(SaveControl::new(request.clone()));
        let worker = control.clone();
        let mut snapshot = scene.terrains().clone();
        let thread = std::thread::Builder::new()
            .name("rve-terrain-save".into())
            .spawn(move || {
                let result = snapshot.save_controlled(&root, worker);
                (snapshot, result)
            })
            .map_err(|e| format!("terrain Save: {e}"))?;
        self.terrain_watch.before_save();
        self.state.terrain_saving = Some(control.clone());
        self.terrain_writer = Some(PendingSave {
            thread: Some(thread),
            after,
            then: None,
            control,
            request,
            revision: scene.revision(),
        });
        Ok(true)
    }
    pub(super) fn poll_terrain_save(&mut self) -> bool {
        if self
            .terrain_writer
            .as_ref()
            .is_none_or(|p| !p.thread.as_ref().unwrap().is_finished())
        {
            return false;
        }
        self.finish_terrain_save();
        true
    }
    pub(super) fn finish_terrain_save(&mut self) {
        let Some(mut job) = self.terrain_writer.take() else {
            return;
        };
        let result = job
            .thread
            .take()
            .unwrap()
            .join()
            .map_err(|_| "terrain Save worker stopped".to_owned())
            .and_then(|(snapshot, result)| {
                let scene = self
                    .state
                    .scene
                    .as_mut()
                    .ok_or("the document closed during terrain Save")?;
                if scene.revision() != job.revision {
                    return Err("document changed during terrain Save".into());
                }
                if result.is_ok() {
                    // A cold scan may finish without a file transaction. In
                    // that case cancellation still wins until this point.
                    job.control.commit()?;
                }
                scene.terrains_mut().accept_save(snapshot)?;
                result
            });
        self.state.terrain_saving = None;
        let result = result.and_then(|()| match &job.after {
            AfterSave::Document(target) => {
                self.write_saved_document(target.clone())?;
                Ok(Some(target.as_str().to_owned()))
            }
            AfterSave::Play => {
                self.play_after_terrain_save();
                Ok(None)
            }
            AfterSave::Terrain => {
                self.state.log.info("Terrain saved");
                Ok(None)
            }
        });
        if let Some(call) = &job.request {
            let reply = match &result {
                Ok(path) => ToolResult::json(serde_json::json!({"path":path})),
                Err(e) => ToolResult::error(e.clone()),
            };
            call.respond(reply);
        }
        match result {
            Ok(_) => {
                if let Some(then) = job.then.take() {
                    self.after_saved(*then);
                }
            }
            Err(e) => self.state.log.error(format!("Terrain Save: {e}")),
        }
    }
    pub(super) fn after_saved(&mut self, then: Action) {
        if self.state.viewer.is_some() {
            if matches!(then, Action::BuildPlayerAt { .. }) && self.state.has_unsaved_changes() {
                self.close_asset();
                self.run_guarded(then);
            } else {
                self.run_confirmed(then);
            }
        } else {
            match self.state.save_project_prefabs() {
                Ok(()) => self.run_confirmed(then),
                Err(error) => self.state.log.error(error),
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::terrain_brush::{Tool, tests::brush};
    use crate::terrain_edit::streaming_tests::{Files, SCENE, grid};
    use engine_terrain::ChunkCoord;
    pub(in crate::app) fn editing() -> (Files, EditorApp) {
        editing_side(9)
    }
    fn editing_side(side: i32) -> (Files, EditorApp) {
        let files = Files::new(grid(side, 1));
        let root = files.assets.parent().unwrap();
        std::fs::write(files.assets.join("main.rvescene"), SCENE).unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            "id='game'\nname='Game'\nversion='1'\n[[scenes]]\npath='/main.rvescene'\n",
        )
        .unwrap();
        let mut state = EditorState::new(None);
        state.project = Some(OpenProject::open(root).unwrap());
        let mut scene = files.open();
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
            .unwrap();
        state.scene = Some(scene);
        (files, EditorApp::new_for_mcp_tests_with_state(state))
    }
    fn submit(app: &mut EditorApp, after: Action) {
        app.state.action(Action::SaveThen(Box::new(after.clone())));
        app.state.action(Action::Exit);
        app.run_actions();
        assert!(!app.exit);
        assert!(app.state.terrain_saving.is_some());
        assert_eq!(
            app.terrain_writer.as_ref().unwrap().then.as_deref(),
            Some(&after)
        );
        assert!(app.state.scene.as_ref().unwrap().is_dirty());
        assert!(app.begin_terrain_save(AfterSave::Terrain).is_err());
    }
    #[test]
    fn terrain_save_then_replaces_the_document_once_after_a_successful_commit() {
        let (files, mut app) = editing();
        let registry = app.state.scene.as_ref().unwrap().terrains().registry_id;
        submit(&mut app, Action::NewScene);
        assert_eq!(
            app.state.scene.as_ref().unwrap().terrains().registry_id,
            registry
        );
        app.finish_terrain_save();
        let next = app.state.scene.as_ref().unwrap().terrains().registry_id;
        assert_ne!(next, registry);
        assert!(app.state.scene.as_ref().unwrap().path().is_none());
        assert!(!app.poll_terrain_save());
        app.finish_terrain_save();
        assert_eq!(
            app.state.scene.as_ref().unwrap().terrains().registry_id,
            next
        );
        assert!(files.assets.join("land.chunks/far.rvetfar").is_file());
        let saved = files.open();
        let chunk = saved
            .terrain_for_object("earth")
            .unwrap()
            .pages()
            .unwrap()
            .read(ChunkCoord::new(0, 0))
            .unwrap();
        assert!(chunk.height_q(0, 0).unwrap() > 0);
    }
    #[test]
    fn terrain_save_then_build_checks_its_original_target_only_after_save() {
        let (files, mut app) = editing();
        // An existing output fails validation before an export process can start.
        submit(
            &mut app,
            Action::BuildPlayerAt {
                output: files.assets.clone(),
                with_server: true,
                profile: crate::build::BuildProfile::Debug,
            },
        );
        assert_eq!(app.state.build_succeeded, None);
        app.finish_terrain_save();
        assert!(!app.state.scene.as_ref().unwrap().is_dirty());
        assert_eq!(app.state.build_succeeded, Some(false));
        assert!(app.state.build_output_tail[0].contains("output directory already exists"));
        assert!(app.state.build.is_none());
        app.state.build_succeeded = None;
        app.finish_terrain_save();
        assert_eq!(app.state.build_succeeded, None);
    }
    #[test]
    fn terrain_save_then_close_stays_in_the_document_after_failure_and_can_retry() {
        let (files, mut app) = editing();
        let c = ChunkCoord::new(4, 4);
        let old = std::fs::read(files.chunk(c)).unwrap();
        std::fs::write(files.chunk(c), b"unreadable").unwrap();
        let registry = app.state.scene.as_ref().unwrap().terrains().registry_id;
        submit(&mut app, Action::Exit);
        app.finish_terrain_save();
        assert!(!app.exit);
        assert!(!app.state.editor_modal_open());
        let scene = app.state.scene.as_ref().unwrap();
        assert!(scene.is_dirty() && scene.can_undo());
        assert_eq!(scene.terrains().registry_id, registry);
        assert_eq!(std::fs::read(files.chunk(c)).unwrap(), b"unreadable");
        std::fs::write(files.chunk(c), old).unwrap();
        submit(&mut app, Action::Exit);
        app.finish_terrain_save();
        assert!(app.exit);
        assert!(!app.state.scene.as_ref().unwrap().is_dirty());
    }
    #[test]
    fn terrain_save_then_during_watcher_debounce_rechecks_an_untouched_distant_chunk() {
        for side in [5, 9] {
            let (files, mut app) = editing_side(side);
            let scene = app.state.scene.as_mut().unwrap();
            scene.terrains_mut().save_dirty(&files.assets).unwrap();
            let here = files.chunk(ChunkCoord::new(0, 0));
            let before = std::fs::read(&here).unwrap();
            scene
                .apply_terrain_brush_path(0, brush(Tool::Raise), [[4., 4.]])
                .unwrap();
            let distant = files.chunk(ChunkCoord::new(side / 2, side / 2));
            let mut external = std::fs::read(&distant).unwrap();
            external[0] ^= 1;
            std::fs::write(&distant, &external).unwrap();
            app.asset_changes.add(
                AssetChanges {
                    rescan: true,
                    ..Default::default()
                },
                Instant::now(),
            );
            assert!(!app.terrain_watch.pending());
            submit(&mut app, Action::Exit);
            app.finish_terrain_save();
            assert!(!app.exit);
            let scene = app.state.scene.as_mut().unwrap();
            assert!(scene.is_dirty() && scene.undo());
            assert_eq!(std::fs::read(here).unwrap(), before);
            assert_eq!(std::fs::read(distant).unwrap(), external);
        }
    }

    #[test]
    fn terrain_save_cancelled_after_no_op_verification_never_saves_the_document() {
        let (files, mut app) = editing();
        app.state
            .scene
            .as_mut()
            .unwrap()
            .terrains_mut()
            .save_dirty(&files.assets)
            .unwrap();
        app.state.scene = Some(files.open());
        app.mcp_save_scene(Some("never.rvescene")).unwrap();
        let job = app.terrain_writer.as_mut().unwrap();
        let ready = job.thread.take().unwrap().join().unwrap();
        assert!(ready.1.is_ok());
        // The worker has no chunks to install. An abandoned request can still
        // win the race before the main thread commits the document.
        assert!(job.control.cancel());
        job.thread = Some(std::thread::spawn(move || ready));
        app.finish_terrain_save();
        assert!(!files.assets.join("never.rvescene").exists());
        assert_eq!(
            app.state.scene.as_ref().unwrap().path().unwrap().as_str(),
            "main.rvescene"
        );
        assert!(!app.state.editor_modal_open());
    }

    #[test]
    fn terrain_mcp_save_as_changes_the_target_only_after_commit() {
        let (files, mut app) = editing();
        let scene_path = |app: &EditorApp| {
            app.state
                .scene
                .as_ref()
                .unwrap()
                .path()
                .unwrap()
                .to_string()
        };
        let target = "copy.rvescene";
        app.mcp_save_scene(Some(target)).unwrap();
        assert!(app.terrain_writer.is_some());
        assert!(!files.assets.join(target).exists());
        assert_eq!(scene_path(&app), "main.rvescene");
        app.finish_terrain_save();
        assert!(files.assets.join(target).is_file());
        assert_eq!(scene_path(&app), target);
        assert!(!app.state.scene.as_ref().unwrap().is_dirty());
        assert!(app.state.scene.as_mut().unwrap().undo());
    }
}
