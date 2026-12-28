//! Background loading of terrain foliage with far billboards and baking of their pictures.

use super::render::prepare_foliage_assets;
use engine_assets::Assets;
use engine_resources::ResourceHandle;
use engine_scene_render::billboard::{Billboard, bake_billboard};
use engine_scene_render::foliage::FoliageAssets;
use engine_terrain::TerrainFoliageType;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Everything the assets and the picture depend on besides the content of files: the model and its
/// materials.
type BillboardKey = (Option<String>, Vec<String>);

/// `None` for a model that failed to load or shows nothing.
type Baked = Option<Arc<Billboard>>;

/// Loaded for the creation of a terrain, so that it reads no files itself.
pub(super) type Loaded = Result<Arc<FoliageAssets>, String>;

struct Ready {
    baked: Baked,
    /// `None` once no terrain waits for its creation.
    assets: Option<Loaded>,
    dependencies: HashSet<String>,
}

enum Entry {
    Baking(Receiver<Ready>),
    Ready(Ready),
}

#[derive(Default)]
pub(super) struct BillboardCache {
    entries: HashMap<BillboardKey, Entry>,
}

fn key(ty: &TerrainFoliageType) -> BillboardKey {
    (ty.model.clone(), ty.materials.clone())
}

impl BillboardCache {
    /// Whether the assets and billboards of all `types` are prepared. Starts the next missing one,
    /// one at a time.
    pub(super) fn ready(
        &mut self,
        assets: &Assets,
        resources: &ResourceHandle,
        types: &[TerrainFoliageType],
    ) -> bool {
        let mut baking = false;
        for entry in self.entries.values_mut() {
            let Entry::Baking(receiver) = entry else {
                continue;
            };
            match receiver.try_recv() {
                Ok(ready) => *entry = Entry::Ready(ready),
                Err(TryRecvError::Empty) => baking = true,
                Err(TryRecvError::Disconnected) => {
                    *entry = Entry::Ready(Ready {
                        baked: None,
                        assets: Some(Err("the loading task has failed".into())),
                        dependencies: HashSet::new(),
                    });
                }
            }
        }
        let mut wanted = types.iter().filter(|ty| ty.has_billboards());
        let Some(missing) = wanted.clone().find(|ty| match self.entries.get(&key(ty)) {
            Some(Entry::Baking(_)) => false,
            Some(Entry::Ready(ready)) => ready.assets.is_none(),
            None => true,
        }) else {
            return wanted.all(|ty| matches!(self.entries[&key(ty)], Entry::Ready(_)));
        };
        if !baking {
            let (sender, receiver) = channel();
            let (assets, resources, ty) = (assets.clone(), resources.clone(), missing.clone());
            // Files changed since the picture was baked would have removed it.
            let baked = self.get(missing);
            std::thread::spawn(move || {
                let mut dependencies = HashSet::new();
                let prepared = prepare_foliage_assets(&assets, &resources, &ty, &mut dependencies);
                let baked = baked.or_else(|| {
                    let set = prepared.as_ref().ok()?;
                    bake_billboard(&ty, set).map(Arc::new)
                });
                let _ = sender.send(Ready {
                    baked,
                    assets: Some(prepared.map(Arc::new)),
                    dependencies,
                });
            });
            self.entries.insert(key(missing), Entry::Baking(receiver));
        }
        false
    }

    pub(super) fn get(&self, ty: &TerrainFoliageType) -> Baked {
        match self.entries.get(&key(ty)) {
            Some(Entry::Ready(ready)) if ty.has_billboards() => ready.baked.clone(),
            _ => None,
        }
    }

    /// Assets of a type with billboards after `ready`, or the error of loading them, and the files
    /// they depend on.
    pub(super) fn assets(&self, ty: &TerrainFoliageType) -> Option<(Loaded, &HashSet<String>)> {
        match self.entries.get(&key(ty)) {
            Some(Entry::Ready(ready)) if ty.has_billboards() => {
                Some((ready.assets.clone()?, &ready.dependencies))
            }
            _ => None,
        }
    }

    /// Called while no terrain waits for its creation: frees the assets and forgets everything
    /// but the pictures that terrains on the GPU hold.
    pub(super) fn prune(&mut self) {
        self.entries.retain(|_, entry| match entry {
            Entry::Baking(_) => false,
            Entry::Ready(ready) => {
                ready.assets = None;
                let held = |b: &Arc<Billboard>| Arc::strong_count(b) > 1;
                ready.baked.as_ref().is_some_and(held)
            }
        });
    }

    /// Forgets pictures whose files changed. The files of an unfinished one are not known yet.
    pub(super) fn reload(&mut self, changed: impl Fn(&HashSet<String>) -> bool) {
        self.entries.retain(|_, entry| match entry {
            Entry::Baking(_) => false,
            Entry::Ready(ready) => !changed(&ready.dependencies),
        });
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::OpenProject;
    use crate::viewport::render::prepare_foliage_type;

    fn wait(cache: &mut BillboardCache, project: &OpenProject, types: &[TerrainFoliageType]) {
        while !cache.ready(&project.assets, &project.resource_handle(), types) {
            std::thread::yield_now();
        }
    }

    #[test]
    fn creation_uses_the_assets_loaded_in_the_background() {
        let root = std::env::temp_dir().join(format!("rve-foliage-once-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Assets")).unwrap();
        let manifest = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game/project.rveproject"
        );
        std::fs::copy(manifest, root.join("project.rveproject")).unwrap();
        let file = root.join("Assets/oak.rvetree");
        std::fs::write(&file, "version = 1\nstyle = 'ps1'\n").unwrap();
        let project = OpenProject::open(&root).unwrap();
        let kind = Some(engine_terrain::TerrainFoliageKind::Mesh);
        let mut ty = TerrainFoliageType::with_kind(0, "Tree", kind);
        ty.model = Some("/oak.rvetree".into());
        ty.billboard_distance = 60.0;
        let mut broken = ty.clone();
        broken.model = Some("/missing.rvetree".into());
        let mut cache = BillboardCache::default();
        wait(&mut cache, &project, &[ty.clone(), broken.clone()]);
        // Another load would fail now.
        std::fs::remove_file(&file).unwrap();

        let mut log = crate::console::ConsoleLog::default();
        let mut create = |ty: &TerrainFoliageType| {
            let mut files = HashSet::new();
            let assets =
                prepare_foliage_type(&project, &cache, "a.rveterrain", ty, &mut log, &mut files);
            (assets, files)
        };
        let (assets, files) = create(&ty);
        assert!(assets.unwrap().models.contains_key("oak.rvetree"));
        assert!(files.contains("oak.rvetree"));
        // Its error is reported, and the terrain waits for its file.
        let (assets, files) = create(&broken);
        assert!(assets.is_none() && files.contains("missing.rvetree"));
        // A type without billboards is loaded by the creation itself.
        ty.billboard_distance = 0.0;
        assert!(create(&ty).0.is_none());
        assert_eq!(log.entries().count(), 2);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn pictures_are_baked_once_and_again_after_their_files_change() {
        let root = std::env::temp_dir().join(format!("rve-billboards-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Assets/trees")).unwrap();
        let manifest = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game/project.rveproject"
        );
        std::fs::copy(manifest, root.join("project.rveproject")).unwrap();
        let write = |name: &str, seed: u32| {
            let text = format!("version = 1\nstyle = 'ps1'\nseed = {seed}\n");
            std::fs::write(root.join("Assets/trees").join(name), text).unwrap();
        };
        write("oak.rvetree", 1);
        write("pine.rvetree", 2);
        let project = OpenProject::open(&root).unwrap();
        let tree = |id: u8, model: &str| {
            let kind = Some(engine_terrain::TerrainFoliageKind::Mesh);
            let mut ty = TerrainFoliageType::with_kind(id, "Tree", kind);
            ty.model = Some(model.into());
            ty.billboard_distance = 60.0;
            ty
        };
        let mut types = [
            tree(0, "/trees/oak.rvetree"),
            tree(1, "/trees/pine.rvetree"),
            tree(2, "/trees/missing.rvetree"),
        ];
        let mut cache = BillboardCache::default();
        assert!(!cache.ready(&project.assets, &project.resource_handle(), &types));
        wait(&mut cache, &project, &types);
        let [oak, pine] = [0, 1].map(|index| cache.get(&types[index]).unwrap());
        assert_ne!(oak.albedo, pine.albedo);
        // The terrain is created without the picture of a broken model.
        assert!(cache.get(&types[2]).is_none());

        // Another distance needs no new picture, and none is used if the mesh ends before it.
        types[0].billboard_distance = 100.0;
        assert!(cache.ready(&project.assets, &project.resource_handle(), &types));
        assert!(Arc::ptr_eq(&oak, &cache.get(&types[0]).unwrap()));
        types[0].billboard_distance = types[0].max_distance;
        assert!(cache.get(&types[0]).is_none());
        types[0].billboard_distance = 60.0;

        write("oak.rvetree", 3);
        cache.reload(|dependencies| dependencies.contains("trees/oak.rvetree"));
        assert!(!cache.ready(&project.assets, &project.resource_handle(), &types));
        wait(&mut cache, &project, &types);
        assert_ne!(oak.albedo, cache.get(&types[0]).unwrap().albedo);
        assert!(Arc::ptr_eq(&pine, &cache.get(&types[1]).unwrap()));

        // Only the pictures held by a terrain stay, without the assets.
        let model = Arc::downgrade(&cache.assets(&types[1]).unwrap().0.unwrap());
        cache.prune();
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.get(&types[1]).is_some());
        assert!(cache.assets(&types[1]).is_none());
        assert!(model.upgrade().is_none());

        // The next creation loads the model in the background again and keeps the picture.
        assert!(!cache.ready(&project.assets, &project.resource_handle(), &types[1..2]));
        wait(&mut cache, &project, &types[1..2]);
        assert!(cache.assets(&types[1]).unwrap().0.is_ok());
        assert!(Arc::ptr_eq(&pine, &cache.get(&types[1]).unwrap()));
        std::fs::remove_dir_all(root).unwrap();
    }
}
