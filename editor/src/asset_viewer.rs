//! Изолированный просмотр ресурса. В активном слоте остаётся ровно один документ,
//! поэтому picking, Hierarchy, Inspector и команды префаба видят одинаковые объекты.
use crate::assets_fs::{AssetKind, is_tree};
use crate::scene_edit::EditorScene;
use crate::state::EditorState;
use crate::viewport::camera::EditorCamera;
use engine_terrain::ChunkCoord;

pub struct Viewer {
    pub path: String,
    pub kind: AssetKind,
    pub selection: Selection,
    pub fit: bool,
    pub scene: Option<EditorScene>,
    pub changes: crate::asset_watch::AssetChanges,
    camera: EditorCamera,
    filter: String,
    game_camera: Option<String>,
    chunk: Option<(String, ChunkCoord)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Selection {
    Root,
    Mesh(usize),
    Chunk(ChunkCoord),
    Trunk,
    Branches,
    Foliage,
    Bark,
    Leaves,
}

impl EditorState {
    pub fn main_scene(&self) -> Option<&EditorScene> {
        match &self.viewer {
            Some(viewer) => viewer.scene.as_ref(),
            None => self.scene.as_ref(),
        }
    }

    pub fn asset_preview(&self) -> bool {
        self.viewer
            .as_ref()
            .is_some_and(|v| v.kind != AssetKind::Prefab)
    }

    /// Префаб допускает один корень. Создание без явного родителя добавляет ребёнка.
    pub fn viewer_root(&self, parent: Option<&str>) -> Option<String> {
        if parent.is_some() || self.viewer.as_ref()?.kind != AssetKind::Prefab {
            return None;
        }
        self.scene
            .as_ref()?
            .view()
            .objects
            .iter()
            .find(|o| o.parent.is_none())
            .map(|o| o.id.clone())
    }

    pub fn viewing_tree(&self) -> bool {
        self.viewer.as_ref().is_some_and(|v| is_tree(&v.path))
    }

    pub fn viewer_dirty(&self) -> bool {
        if self.viewing_tree() {
            self.tree_document
                .as_ref()
                .is_some_and(|doc| doc.is_dirty())
        } else {
            self.viewer.is_some() && self.scene.as_ref().is_some_and(EditorScene::is_dirty)
        }
    }

    pub fn park_scene(&mut self, path: String) {
        self.viewer = Some(Box::new(Viewer {
            kind: AssetKind::of(&path),
            path,
            selection: Selection::Root,
            fit: true,
            scene: self.scene.take(),
            changes: Default::default(),
            camera: std::mem::take(&mut self.camera),
            filter: std::mem::take(&mut self.hierarchy_filter),
            game_camera: self.game_camera.take(),
            chunk: self.selected_terrain_chunk.take(),
        }));
    }

    pub fn restore_scene(&mut self) -> Option<crate::asset_watch::AssetChanges> {
        let viewer = self.viewer.take()?;
        self.scene = viewer.scene;
        self.scene_replaced();
        self.camera = viewer.camera;
        self.hierarchy_filter = viewer.filter;
        self.game_camera = viewer.game_camera;
        self.selected_terrain_chunk = viewer.chunk;
        self.advance_mcp_generation();
        if let Some(scene) = &mut self.scene
            && let Err(error) = scene.reload_prefabs()
        {
            self.log.error(error);
        }
        self.check_scene_file();
        Some(viewer.changes)
    }
}
