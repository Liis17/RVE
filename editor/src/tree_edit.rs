//! Документ окна Tree Generator: открытый `.rvetree`, его история и сохранение, а также фоновая
//! сборка модели для превью. Формат и генерация — в `engine-tree` и `engine-assets`.

use crate::asset_refs::PathRemap;
use crate::asset_watch::AssetChanges;
use crate::assets_fs::AssetsDir;
use crate::state::{Action, EditorState, SceneViewInfo};
use engine_assets::{Assets, Model};
use engine_files::VirtualPath;
use engine_tree::{TREE_EXTENSION, TreeAsset, presets};
use std::sync::Arc;
use std::time::{Duration, Instant};

const UNDO_LIMIT: usize = 128;

/// Открытое в окне дерево и его сохранённое состояние.
pub struct TreeDocument {
    /// Путь от корня Assets.
    pub path: String,
    pub tree: TreeAsset,
    saved: TreeAsset,
    undo: Vec<TreeAsset>,
    redo: Vec<TreeAsset>,
    /// Состояние до незаконченного жеста: слайдер ещё удерживают или в поле вводят число.
    gesture: Option<TreeAsset>,
    /// Последний известный текст файла: по нему распознаётся внешняя правка.
    disk_text: String,
    /// Новый текст файла, пришедший поверх несохранённых правок.
    pub conflict: Option<String>,
    /// Файл удалён с диска; Save создаёт его заново.
    pub missing: bool,
    pub error: Option<String>,
}

impl TreeDocument {
    pub fn open(assets: &AssetsDir, path: &str) -> Result<Self, String> {
        let file = assets.resolve(path).map_err(|error| error.to_string())?;
        let text = std::fs::read_to_string(&file).map_err(|error| format!("{path}: {error}"))?;
        let tree = TreeAsset::parse(&text).map_err(|error| format!("{path}: {error}"))?;
        Ok(Self {
            path: path.to_owned(),
            saved: tree.clone(),
            tree,
            undo: Vec::new(),
            redo: Vec::new(),
            gesture: None,
            disk_text: text,
            conflict: None,
            missing: false,
            error: None,
        })
    }

    pub fn is_dirty(&self) -> bool {
        self.tree != self.saved
    }

    pub fn can_undo(&self) -> bool {
        self.gesture.is_some() || !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        self.gesture.is_none() && !self.redo.is_empty()
    }

    /// Записывает правку в историю. `before` — дерево до виджетов этого кадра. Пока `editing`,
    /// правки копятся в одну запись: жест слайдера отменяется целиком.
    pub fn track(&mut self, before: TreeAsset, editing: bool) {
        if before != self.tree && self.gesture.is_none() {
            self.gesture = Some(before);
        }
        if !editing {
            self.finish_gesture();
        }
    }

    fn finish_gesture(&mut self) {
        let Some(before) = self.gesture.take().filter(|before| *before != self.tree) else {
            return;
        };
        self.undo.push(before);
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) {
        self.finish_gesture();
        if let Some(previous) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.tree, previous));
        }
    }

    pub fn redo(&mut self) {
        self.finish_gesture();
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.tree, next));
        }
    }

    /// Возвращает сохранённое состояние; само возвращение тоже отменяется.
    pub fn revert(&mut self) {
        self.finish_gesture();
        let before = std::mem::replace(&mut self.tree, self.saved.clone());
        self.track(before, false);
    }

    /// Пишет дерево в файл. Дерево, которое нельзя сгенерировать, и файл, изменённый извне, не
    /// перезаписываются.
    pub fn save(&mut self, assets: &AssetsDir) -> Result<(), String> {
        self.finish_gesture();
        let result = self.write(assets);
        self.error = result.as_ref().err().cloned();
        result
    }

    fn write(&mut self, assets: &AssetsDir) -> Result<(), String> {
        let named = |error: String| format!("{}: {error}", self.path);
        let text = self
            .tree
            .to_toml()
            .map_err(|error| named(error.to_string()))?;
        Assets::new(assets.root())
            .build_tree(&self.tree)
            .map_err(|error| named(error.to_string()))?;
        let file = assets
            .resolve(&self.path)
            .map_err(|error| error.to_string())?;
        match std::fs::read_to_string(&file) {
            Ok(current) if current != self.disk_text => {
                self.conflict = Some(current);
                return Err(named(
                    "changed on disk; choose Reload from disk or Keep edits first".to_owned(),
                ));
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(named(error.to_string()));
            }
            _ => {}
        }
        crate::scene_edit::write_atomic(&file, text.as_bytes()).map_err(named)?;
        self.disk_text = text;
        self.saved = self.tree.clone();
        self.missing = false;
        Ok(())
    }

    /// Файл на диске мог измениться. Несохранённые правки не затираются.
    pub fn refresh_external(&mut self, assets: &AssetsDir, changes: &AssetChanges) {
        let touched = changes.rescan
            || VirtualPath::parse(&self.path)
                .is_ok_and(|path| changes.contains_path_or_parent(&path));
        if !touched {
            return;
        }
        let Ok(file) = assets.resolve(&self.path) else {
            return;
        };
        match std::fs::read_to_string(&file) {
            Ok(text) => {
                self.missing = false;
                if text == self.disk_text {
                    return;
                }
                if self.is_dirty() {
                    self.conflict = Some(text);
                } else {
                    self.reload(text);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self.missing = true,
            Err(error) => self.error = Some(format!("{}: {error}", self.path)),
        }
    }

    /// Принимает внешнюю версию файла; история начинается заново.
    pub fn reload(&mut self, text: String) {
        self.conflict = None;
        match TreeAsset::parse(&text) {
            Ok(tree) => {
                self.disk_text = text;
                self.saved = tree.clone();
                self.tree = tree;
                self.undo.clear();
                self.redo.clear();
                self.gesture = None;
                self.error = None;
            }
            Err(error) => {
                self.conflict = Some(text);
                self.error = Some(format!("{}: {error}", self.path));
            }
        }
    }

    /// Оставляет правки: следующий Save заменит внешнюю версию файла.
    pub fn keep_edits(&mut self) {
        if let Some(text) = self.conflict.take() {
            self.disk_text = text;
            self.error = None;
        }
    }

    /// Следует за переименованием файла и, если ссылки обновлены, его текстур.
    pub fn follow_rename(
        &mut self,
        assets: &AssetsDir,
        remap: &PathRemap,
        update_references: bool,
    ) {
        if let Some(path) = remap.map_asset_path(&self.path) {
            self.path = path;
        }
        if !update_references {
            return;
        }
        let mut changed = false;
        let states = [&mut self.tree, &mut self.saved]
            .into_iter()
            .chain(&mut self.undo)
            .chain(&mut self.redo)
            .chain(&mut self.gesture);
        for tree in states {
            for texture in [
                &mut tree.bark.texture,
                &mut tree.bark.normal_texture,
                &mut tree.leaves.texture,
            ]
            .into_iter()
            .flatten()
            {
                if let Some(path) = remap.map_asset_path(texture.trim_start_matches('/')) {
                    *texture = format!("/{path}");
                    changed = true;
                }
            }
        }
        // Файл переписан той же операцией: это не внешняя правка.
        if changed
            && let Ok(file) = assets.resolve(&self.path)
            && let Ok(text) = std::fs::read_to_string(file)
            && TreeAsset::parse(&text).is_ok_and(|tree| tree == self.saved)
        {
            self.disk_text = text;
        }
    }
}

/// Создаёт в `folder` дерево из первого пресета и возвращает путь; файл не перезаписывается.
pub fn create(assets: &AssetsDir, folder: &str, name: &str) -> Result<String, String> {
    let suffix = format!(".{TREE_EXTENSION}");
    let stem = name.strip_suffix(&suffix).unwrap_or(name).trim();
    if stem.is_empty() {
        return Err("имя дерева не должно быть пустым".to_owned());
    }
    let text = presets()[0]
        .tree
        .to_toml()
        .map_err(|error| error.to_string())?;
    assets
        .create_file(folder, &format!("{stem}{suffix}"), &text)
        .map_err(|error| error.to_string())
}

/// Открывает дерево в окне. Несохранённые правки другого дерева сначала требуют выбора.
pub fn open(state: &mut EditorState, path: &str) {
    if state.viewing_tree() {
        state.action(Action::OpenAsset(path.to_owned()));
        return;
    }
    state.tree_editor_requested = true;
    if state
        .tree_document
        .as_ref()
        .is_some_and(|document| document.path == path)
    {
        return;
    }
    if state
        .tree_document
        .as_ref()
        .is_some_and(TreeDocument::is_dirty)
    {
        state.tree_pending_path = Some(path.to_owned());
        return;
    }
    let Some(project) = &state.project else {
        return;
    };
    match TreeDocument::open(&project.assets_dir, path) {
        Ok(document) => {
            state.tree_preview.clear();
            state.tree_document = Some(document);
            state.tree_preview.fit = true;
        }
        Err(error) => state.log.error(error),
    }
}

/// Сохраняет открытое дерево и сразу обновляет его в сцене.
pub fn save(state: &mut EditorState) -> Result<(), String> {
    let (Some(document), Some(project)) = (&mut state.tree_document, &state.project) else {
        return Ok(());
    };
    document.save(&project.assets_dir)?;
    let path = document.path.clone();
    state.action(Action::AssetSaved(path));
    Ok(())
}

/// Готовая модель превью.
pub struct BuiltTree {
    pub model: Arc<Model>,
    pub triangles: usize,
    pub vertices: usize,
    pub time: Duration,
}

struct BuildJob {
    tree: TreeAsset,
    result: flume::Receiver<Result<BuiltTree, String>>,
}

/// Камера, ветер и модель превью Tree Generator.
///
/// Модель собирает фоновый поток: реалистичные текстуры занимают десятки миллисекунд. Одновременно
/// идёт не больше одной сборки; изменённое за это время дерево собирается следующим, поэтому
/// промежуточные состояния слайдера пропускаются.
pub struct TreePreview {
    pub view: SceneViewInfo,
    pub texture: Option<egui::TextureId>,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    /// Навести камеру на дерево, когда модель будет готова.
    pub fit: bool,
    pub wind: bool,
    pub wind_strength: f32,
    pub built: Option<BuiltTree>,
    /// Растёт с каждой новой моделью: по нему renderer замечает замену.
    pub revision: u64,
    pub error: Option<String>,
    /// Дерево последней законченной сборки, удачной или нет.
    source: Option<TreeAsset>,
    job: Option<BuildJob>,
}

impl Default for TreePreview {
    fn default() -> Self {
        Self {
            view: SceneViewInfo::default(),
            texture: None,
            yaw: 0.6,
            pitch: 0.16,
            zoom: 1.0,
            fit: true,
            wind: true,
            wind_strength: 6.0,
            built: None,
            revision: 0,
            error: None,
            source: None,
            job: None,
        }
    }
}

impl TreePreview {
    pub fn is_building(&self) -> bool {
        self.job.is_some()
    }

    /// Забирает готовую модель и, если дерево с тех пор изменилось, запускает новую сборку.
    /// `true` — закончилась сборка, и интерфейс нужно перерисовать.
    pub fn update(&mut self, tree: &TreeAsset, assets: &Assets) -> bool {
        let mut finished = false;
        if let Some(job) = &self.job {
            let result = match job.result.try_recv() {
                Ok(result) => result,
                Err(flume::TryRecvError::Empty) => return false,
                Err(flume::TryRecvError::Disconnected) => {
                    Err("tree generation thread stopped unexpectedly".to_owned())
                }
            };
            finished = true;
            self.source = self.job.take().map(|job| job.tree);
            match result {
                Ok(built) => {
                    self.built = Some(built);
                    self.revision += 1;
                    self.error = None;
                }
                Err(error) => self.error = Some(error),
            }
        }
        if self.source.as_ref() == Some(tree) {
            return finished;
        }
        let (sender, result) = flume::bounded(1);
        let (job_tree, assets) = (tree.clone(), assets.clone());
        let spawned = std::thread::Builder::new()
            .name("rve-tree-preview".to_owned())
            .spawn(move || {
                let _ = sender.send(build(&job_tree, &assets));
            });
        match spawned {
            Ok(_) => {
                self.job = Some(BuildJob {
                    tree: tree.clone(),
                    result,
                });
            }
            Err(error) => {
                self.source = Some(tree.clone());
                self.error = Some(error.to_string());
            }
        }
        finished
    }

    /// Текстуры дерева изменились на диске: параметры прежние, но модель устарела.
    pub fn refresh_textures(&mut self, tree: &TreeAsset, changes: &AssetChanges) {
        let touched = changes.rescan
            || tree.dependencies().iter().any(|path| {
                VirtualPath::parse(path).is_ok_and(|path| changes.contains_path_or_parent(&path))
            });
        if touched {
            self.source = None;
            self.job = None;
        }
    }

    /// Забывает модель закрытого дерева; настройки камеры и ветра остаются.
    pub fn clear(&mut self) {
        *self = Self {
            view: self.view,
            texture: self.texture,
            yaw: self.yaw,
            pitch: self.pitch,
            zoom: self.zoom,
            wind: self.wind,
            wind_strength: self.wind_strength,
            revision: self.revision + 1,
            ..Self::default()
        };
    }
}

fn build(tree: &TreeAsset, assets: &Assets) -> Result<BuiltTree, String> {
    let started = Instant::now();
    let model = assets.build_tree(tree).map_err(|error| error.to_string())?;
    Ok(BuiltTree {
        triangles: model.meshes.iter().map(|mesh| mesh.indices.len() / 3).sum(),
        vertices: model.meshes.iter().map(|mesh| mesh.vertices.len()).sum(),
        time: started.elapsed(),
        model: Arc::new(model),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempAssets(std::path::PathBuf);

    impl TempAssets {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("rve-tree-edit-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
        fn dir(&self) -> AssetsDir {
            AssetsDir::new(self.0.clone())
        }
        fn read(&self, path: &str) -> String {
            std::fs::read_to_string(self.0.join(path)).unwrap()
        }
        fn write(&self, path: &str, text: &str) {
            std::fs::write(self.0.join(path), text).unwrap();
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn changed(path: &str) -> AssetChanges {
        AssetChanges {
            paths: [VirtualPath::parse(path).unwrap()].into(),
            ..AssetChanges::default()
        }
    }

    fn edit(document: &mut TreeDocument, height: f32, editing: bool) {
        let before = document.tree.clone();
        document.tree.trunk.height = height;
        document.track(before, editing);
    }

    #[test]
    fn a_new_tree_is_the_first_preset_and_never_replaces_a_file() {
        let temp = TempAssets::new("create");
        let path = create(&temp.dir(), "", "Oak.rvetree").unwrap();
        assert_eq!(path, "Oak.rvetree");
        let document = TreeDocument::open(&temp.dir(), &path).unwrap();
        assert_eq!(document.tree, presets()[0].tree);
        assert!(!document.is_dirty());
        assert!(create(&temp.dir(), "", "Oak").is_err());
        assert!(create(&temp.dir(), "", " ").is_err());
    }

    #[test]
    fn one_gesture_is_one_undo_step() {
        let temp = TempAssets::new("undo");
        let path = create(&temp.dir(), "", "a").unwrap();
        let mut document = TreeDocument::open(&temp.dir(), &path).unwrap();
        let start = document.tree.trunk.height;
        for height in [5.0, 6.0, 7.0] {
            edit(&mut document, height, true);
        }
        edit(&mut document, 7.0, false);
        edit(&mut document, 9.0, false);
        assert!(document.is_dirty());
        document.undo();
        assert_eq!(document.tree.trunk.height, 7.0);
        document.undo();
        assert_eq!(document.tree.trunk.height, start);
        assert!(!document.can_undo() && !document.is_dirty());
        document.redo();
        document.redo();
        assert_eq!(document.tree.trunk.height, 9.0);
        document.revert();
        assert!(!document.is_dirty());
        document.undo();
        assert_eq!(document.tree.trunk.height, 9.0);
    }

    #[test]
    fn external_changes_reload_a_clean_tree_and_ask_about_edits() {
        let temp = TempAssets::new("external");
        let path = create(&temp.dir(), "", "a").unwrap();
        let mut document = TreeDocument::open(&temp.dir(), &path).unwrap();
        let mut other = presets()[1].tree.clone();
        temp.write(&path, &other.to_toml().unwrap());
        document.refresh_external(&temp.dir(), &changed("unrelated.png"));
        assert_ne!(document.tree, other);
        document.refresh_external(&temp.dir(), &changed(&path));
        assert_eq!(document.tree, other);

        edit(&mut document, 8.0, false);
        other.seed = 77;
        temp.write(&path, &other.to_toml().unwrap());
        // Watcher ещё не сработал, но Save всё равно не затирает чужую правку.
        assert!(document.save(&temp.dir()).is_err());
        assert_eq!(temp.read(&path), other.to_toml().unwrap());
        assert!(document.conflict.is_some());
        document.keep_edits();
        document.save(&temp.dir()).unwrap();
        assert_eq!(TreeAsset::parse(&temp.read(&path)).unwrap(), document.tree);
        assert!(!document.is_dirty());

        std::fs::remove_file(temp.0.join(&path)).unwrap();
        document.refresh_external(&temp.dir(), &changed(&path));
        assert!(document.missing);
        document.save(&temp.dir()).unwrap();
        assert!(!document.missing && temp.0.join(&path).is_file());
    }

    #[test]
    fn save_protects_invalid_external_changes_and_rejects_missing_textures() {
        let temp = TempAssets::new("save");
        let path = create(&temp.dir(), "", "a").unwrap();
        let mut document = TreeDocument::open(&temp.dir(), &path).unwrap();
        temp.write(&path, "broken = [");
        document.refresh_external(&temp.dir(), &changed(&path));
        edit(&mut document, 8.0, false);
        assert!(document.save(&temp.dir()).is_err());
        assert_eq!(temp.read(&path), "broken = [");
        document.keep_edits();
        document.tree.leaves.texture = Some("/missing.png".into());
        assert!(document.save(&temp.dir()).is_err());
        assert_eq!(temp.read(&path), "broken = [");
        document.tree.leaves.texture = None;
        document.save(&temp.dir()).unwrap();
        assert_eq!(TreeAsset::parse(&temp.read(&path)).unwrap(), document.tree);
    }

    #[test]
    fn a_tree_that_cannot_be_generated_is_not_saved() {
        let temp = TempAssets::new("invalid");
        let path = create(&temp.dir(), "", "a").unwrap();
        let mut document = TreeDocument::open(&temp.dir(), &path).unwrap();
        let on_disk = temp.read(&path);
        document.tree.branches = vec![
            engine_tree::Branches {
                count: 128,
                ..Default::default()
            };
            3
        ];
        assert!(document.save(&temp.dir()).is_err());
        assert!(document.error.is_some() && document.is_dirty());
        assert_eq!(temp.read(&path), on_disk);
    }

    #[test]
    fn renames_update_the_path_and_the_textures_without_a_conflict() {
        let temp = TempAssets::new("rename");
        let mut tree = presets()[0].tree.clone();
        tree.bark.texture = Some("/bark.png".to_owned());
        temp.write("a.rvetree", &tree.to_toml().unwrap());
        let mut document = TreeDocument::open(&temp.dir(), "a.rvetree").unwrap();
        document.follow_rename(&temp.dir(), &PathRemap::new("a.rvetree", "b.rvetree"), true);
        std::fs::rename(temp.0.join("a.rvetree"), temp.0.join("b.rvetree")).unwrap();
        assert_eq!(document.path, "b.rvetree");
        edit(&mut document, 8.0, false);

        tree.bark.texture = Some("/new.png".to_owned());
        temp.write("b.rvetree", &tree.to_toml().unwrap());
        document.follow_rename(&temp.dir(), &PathRemap::new("bark.png", "new.png"), true);
        assert_eq!(document.tree.bark.texture.as_deref(), Some("/new.png"));
        document.refresh_external(&temp.dir(), &changed("b.rvetree"));
        assert!(document.conflict.is_none());
        document.undo();
        assert!(!document.is_dirty());
    }

    /// Ждёт фоновую сборку без опроса по таймеру.
    fn finish(preview: &mut TreePreview, tree: &TreeAsset, assets: &Assets) {
        let result = preview.job.as_ref().unwrap().result.recv().unwrap();
        let (sender, receiver) = flume::bounded(1);
        assert!(sender.send(result).is_ok());
        preview.job.as_mut().unwrap().result = receiver;
        preview.update(tree, assets);
    }

    #[test]
    fn preview_builds_the_latest_tree_once_and_rebuilds_for_changed_textures() {
        let temp = TempAssets::new("preview");
        let assets = Assets::new(&temp.0);
        let mut preview = TreePreview::default();
        let mut tree = presets()
            .iter()
            .find(|preset| preset.name == "ps1_bush")
            .unwrap()
            .tree
            .clone();
        preview.update(&tree, &assets);
        // Дерево меняется, пока идёт сборка: промежуточные состояния не собираются.
        for seed in [1, 2, 3] {
            tree.seed = seed;
            preview.update(&tree, &assets);
        }
        finish(&mut preview, &tree, &assets);
        assert_eq!(preview.revision, 1);
        assert_eq!(preview.job.as_ref().unwrap().tree.seed, 3);
        finish(&mut preview, &tree, &assets);
        assert_eq!(preview.revision, 2);
        assert!(!preview.is_building() && preview.error.is_none());
        let built = preview.built.as_ref().unwrap();
        assert!(built.triangles > 0 && built.vertices > 0);
        preview.update(&tree, &assets);
        assert!(!preview.is_building());

        // Ошибка оставляет прошлую модель и не повторяется каждый кадр.
        tree.bark.texture = Some("/missing.png".to_owned());
        preview.update(&tree, &assets);
        finish(&mut preview, &tree, &assets);
        assert!(preview.error.is_some() && preview.built.is_some());
        assert_eq!(preview.revision, 2);
        assert!(!preview.is_building());
        preview.refresh_textures(&tree, &changed("other.png"));
        preview.update(&tree, &assets);
        assert!(!preview.is_building());
        preview.refresh_textures(&tree, &changed("missing.png"));
        preview.update(&tree, &assets);
        assert!(preview.is_building());
    }
}
