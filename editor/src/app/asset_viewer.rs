use super::*;
use crate::assets_fs::{AssetKind, is_tree};
use crate::tree_edit::TreeDocument;

impl EditorApp {
    pub(super) fn request_asset(&mut self, action: Action) {
        if self.state.is_playing() || self.state.pending_play {
            self.state.log.error("Сначала остановите Play-режим");
            return;
        }
        if let Action::OpenAsset(path) = &action
            && self.state.viewer.as_ref().is_some_and(|v| &v.path == path)
        {
            self.state.inspected_asset = None;
            crate::layout::focus_asset(&mut self.dock);
            return;
        }
        if self.state.viewer_dirty() {
            crate::layout::focus_asset(&mut self.dock);
            self.state.unsaved_prompt = Some(UnsavedPrompt { then: action });
        } else {
            self.run_confirmed(action);
        }
    }

    pub(super) fn open_asset(&mut self, path: String) -> Result<(), String> {
        let project = self.state.project.as_ref().ok_or("project is not open")?;
        let asset = VirtualPath::parse(&path).map_err(|e| e.to_string())?;
        let kind = AssetKind::of(&path);
        // Не подменяем текущий документ до успешной загрузки нового.
        let scene = if kind == AssetKind::Prefab {
            let text = project.read_text(&path)?;
            let mut scene = EditorScene::parse(asset, &text, project.prefab_loader())?;
            let root = scene
                .view()
                .objects
                .iter()
                .find(|o| o.parent.is_none())
                .ok_or("Нет корня префаба")?
                .id
                .clone();
            scene.select(Some(&root));
            scene
        } else {
            EditorScene::asset_preview(asset, project.assets_dir.root())?
        };
        if is_tree(&path)
            && self
                .state
                .tree_document
                .as_ref()
                .is_none_or(|d| d.path != path)
        {
            if !self.state.viewing_tree()
                && self
                    .state
                    .tree_document
                    .as_ref()
                    .is_some_and(TreeDocument::is_dirty)
            {
                self.state.tree_pending_path = Some(path);
                return Ok(());
            }
            let tree = TreeDocument::open(&project.assets_dir, &path)?;
            self.state.tree_document = Some(tree);
            self.state.tree_preview.clear();
            self.state.tree_preview.fit = true;
        } else if self.state.viewing_tree() && self.state.viewer_dirty() {
            self.state.tree_document = None;
            self.state.tree_preview.clear();
        }
        if !self.state.asset_preview() && self.state.viewer_dirty() {
            let previous = self.state.scene.as_ref().and_then(|s| s.path().cloned());
            self.remove_autosave(previous.as_ref());
        }
        if self.state.viewer.is_none() {
            if let Some(current) = &mut self.state.scene {
                current.commit_terrain_stroke();
                current.end_continuous_edit();
            }
            self.write_autosave();
            self.state.park_scene(path);
        } else if let Some(viewer) = &mut self.state.viewer {
            viewer.path = path;
            viewer.kind = kind;
            viewer.fit = true;
            viewer.selection = crate::asset_viewer::Selection::Root;
            self.state.camera = Default::default();
            self.state.hierarchy_filter.clear();
        }
        self.set_scene(scene);
        crate::layout::focus_asset(&mut self.dock);
        if kind == AssetKind::Prefab {
            self.offer_recovery();
        }
        Ok(())
    }

    pub(super) fn close_asset(&mut self) {
        let Some(changes) = self.state.restore_scene() else {
            return;
        };
        if !changes.is_empty() {
            self.apply_terrain_asset_changes(&changes);
        }
        self.autosaved_revision = None;
        self.state.terrain_generate.reset();
        self.sync_acoustic_bake_state();
        crate::layout::remove_asset(&mut self.dock);
        if let Some(path) = self.dock.find_tab(&Tab::Scene) {
            let _ = self.dock.set_active_tab(path);
        }
    }

    pub(super) fn save_asset(&mut self) -> Result<(), String> {
        if self.state.viewing_tree() {
            return crate::tree_edit::save(&mut self.state);
        }
        if self.state.asset_preview() {
            return Ok(());
        }
        let target = self
            .state
            .scene
            .as_ref()
            .and_then(|s| s.path())
            .cloned()
            .ok_or("Нет пути префаба")?;
        self.save_target(target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::NewObject;

    #[test]
    fn prefab_viewer_keeps_dirty_scene_and_refreshes_its_instances_after_save() {
        let root = super::super::tests::temp_project("asset-viewer");
        let file = root.join("Assets/door.rveprefab");
        std::fs::write(
            &file,
            "[[objects]]\nid='handle'\nparent='door'\n[[objects]]\nid='door'\n",
        )
        .unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.new_scene();
        app.state
            .create_from_asset("door.rveprefab", None, [0.0; 3]);
        let scene = app.state.scene.as_mut().unwrap();
        assert!(scene.object("door.handle").is_some());
        scene.select(Some("door.handle"));
        app.state.hierarchy_filter = "handle".into();
        app.state.camera.distance = 43.0;
        app.state.inspected_asset = Some("door.rveprefab".into());
        app.state.action(Action::OpenAsset("door.rveprefab".into()));
        app.run_actions();
        assert!(app.state.unsaved_prompt.is_none());
        assert!(app.state.inspected_asset.is_none());
        assert!(app.state.hierarchy_filter.is_empty());
        assert!(app.dock.find_tab(&Tab::AssetViewer).is_some());
        let prefab = app.state.scene.as_mut().unwrap();
        assert_eq!(prefab.selection(), Some("door"));
        assert_eq!(prefab.view().objects.len(), 2);
        prefab.select(Some("handle"));
        prefab
            .edit_object("handle", None, |object| {
                object.name = Some("Knob".into());
                Ok(())
            })
            .unwrap();
        app.state.action(Action::CloseAsset);
        app.run_actions();
        let prompt = app.state.unsaved_prompt.take().unwrap();
        assert_eq!(prompt.then, Action::CloseAsset);
        app.state.action(Action::SaveThen(Box::new(prompt.then)));
        app.run_actions();
        assert!(app.state.viewer.is_none());
        assert!(app.dock.find_tab(&Tab::AssetViewer).is_none());
        assert_eq!(app.state.hierarchy_filter, "handle");
        assert_eq!(app.state.camera.distance, 43.0);
        let scene = app.state.scene.as_mut().unwrap();
        assert!(scene.is_dirty());
        assert_eq!(scene.selection(), Some("door.handle"));
        assert_eq!(scene.selected_object().unwrap().display_name(), "Knob");
        assert!(scene.undo());
        assert!(scene.object("door").is_none());
        assert!(std::fs::read_to_string(file).unwrap().contains("Knob"));
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn asset_viewer_validates_before_switching_and_guards_both_documents_on_exit() {
        let root = super::super::tests::temp_project("asset-guard");
        std::fs::write(root.join("Assets/a.rveprefab"), "[[objects]]\nid='root'").unwrap();
        let mut app = EditorApp::new(None, None, None, false);
        app.state.project = Some(OpenProject::open(&root).unwrap());
        app.new_scene();
        app.state.create_object(&NewObject::Empty, None);
        app.open_asset("a.rveprefab".into()).unwrap();
        assert!(app.open_asset("bad.rveprefab".into()).is_err());
        assert_eq!(app.state.scene.as_ref().unwrap().selection(), Some("root"));
        app.state.create_object(&NewObject::Empty, None);
        assert_eq!(
            app.state
                .scene
                .as_ref()
                .unwrap()
                .selected_object()
                .unwrap()
                .parent
                .as_deref(),
            Some("root")
        );
        app.write_autosave();
        let build = Action::BuildPlayerAt {
            output: root.clone(),
            with_server: false,
            profile: crate::build::BuildProfile::Release,
        };
        app.state.action(build.clone());
        app.run_actions();
        let prompt = app.state.unsaved_prompt.take().unwrap();
        assert_eq!(prompt.then, build);
        app.state.action(Action::Discard(Box::new(prompt.then)));
        app.run_actions();
        assert!(app.state.viewer_dirty());
        let prefab = app.state.scene.as_ref().unwrap().path();
        assert!(
            !AutosaveStore::for_project(&root)
                .read(prefab)
                .copies
                .is_empty()
        );

        app.state.action(Action::Exit);
        app.run_actions();
        let prompt = app.state.unsaved_prompt.take().unwrap();
        app.state.action(Action::Discard(Box::new(prompt.then)));
        app.run_actions();
        assert!(!app.exit);
        assert_eq!(app.state.unsaved_prompt.take().unwrap().then, Action::Exit);
        assert!(app.state.scene.as_ref().unwrap().is_dirty());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn asset_viewer_previews_never_save_a_synthetic_scene() {
        let root = super::super::tests::temp_project("asset-previews");
        let mut app = EditorApp::new(None, None, None, false);
        let project = OpenProject::open(&root).unwrap();
        project.create_terrain_asset("", "Hill").unwrap();
        project.create_material("", "Stone").unwrap();
        crate::tree_edit::create(&project.assets_dir, "", "Oak").unwrap();
        app.state.project = Some(project);
        app.new_scene();
        let generation = app.acoustic_bake.mark_running_for_test();
        for path in ["Hill.rveterrain", "Stone.rvemat", "Oak.rvetree", "Rock.fbx"] {
            app.open_asset(path.into()).unwrap();
            assert!(app.state.world_mut().is_some());
            if path == "Hill.rveterrain" {
                assert!(
                    app.state
                        .scene
                        .as_ref()
                        .unwrap()
                        .terrain_for_object("asset")
                        .is_some()
                );
            }
            if path == "Oak.rvetree" {
                app.state.tree_document.as_mut().unwrap().tree.seed ^= 1;
                app.state
                    .action(Action::OpenAsset("missing.rveprefab".into()));
                app.run_actions();
                let prompt = app.state.unsaved_prompt.take().unwrap();
                app.state.action(Action::Discard(Box::new(prompt.then)));
                app.run_actions();
                assert!(app.state.viewing_tree() && app.state.viewer_dirty());
            }
            assert!(app.mcp_create_prefab("asset").is_err());
            app.state.create_object(&NewObject::Empty, None);
            assert!(!app.state.scene.as_ref().unwrap().is_dirty());
            assert!(
                app.save_target(VirtualPath::parse("bad.rvescene").unwrap())
                    .is_err()
            );
        }
        app.close_asset();
        assert!(app.acoustic_bake.is_running());
        app.acoustic_bake.finish_worker_for_test(generation);
        assert!(app.acoustic_bake.poll());
        assert!(app.state.scene.as_ref().unwrap().object("sun").is_some());
        assert!(!root.join("Assets/bad.rvescene").exists());
        drop(app);
        std::fs::remove_dir_all(root).unwrap();
    }
}
