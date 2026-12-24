//! Background baking of the far billboards of terrain foliage.

use super::render::prepare_foliage_assets;
use engine_assets::Assets;
use engine_resources::ResourceHandle;
use engine_scene_render::billboard::{Billboard, bake_billboard};
use engine_terrain::TerrainFoliageType;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, TryRecvError, channel};

/// Everything a picture depends on besides the content of files: the model and its materials.
type BillboardKey = (Option<String>, Vec<String>);

/// `None` for a model that failed to load or shows nothing.
type Baked = Option<Arc<Billboard>>;

enum Entry {
    Baking(Receiver<(Baked, HashSet<String>)>),
    Ready(Baked, HashSet<String>),
}

#[derive(Default)]
pub(super) struct BillboardCache {
    entries: HashMap<BillboardKey, Entry>,
}

fn key(ty: &TerrainFoliageType) -> BillboardKey {
    (ty.model.clone(), ty.materials.clone())
}

impl BillboardCache {
    /// Whether the billboards of all `types` are baked. Starts the next missing one, one at a time.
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
                Ok((baked, dependencies)) => *entry = Entry::Ready(baked, dependencies),
                Err(TryRecvError::Empty) => baking = true,
                Err(TryRecvError::Disconnected) => *entry = Entry::Ready(None, HashSet::new()),
            }
        }
        let mut wanted = types.iter().filter(|ty| ty.has_billboards());
        let Some(missing) = wanted
            .clone()
            .find(|ty| !self.entries.contains_key(&key(ty)))
        else {
            return wanted.all(|ty| matches!(self.entries[&key(ty)], Entry::Ready(..)));
        };
        if !baking {
            let (sender, receiver) = channel();
            let (assets, resources, ty) = (assets.clone(), resources.clone(), missing.clone());
            std::thread::spawn(move || {
                let mut dependencies = HashSet::new();
                let prepared = prepare_foliage_assets(&assets, &resources, &ty, &mut dependencies);
                // Creation of the terrain reports the error of a type that cannot be loaded.
                let baked = prepared.ok().and_then(|set| bake_billboard(&ty, &set));
                let _ = sender.send((baked.map(Arc::new), dependencies));
            });
            self.entries.insert(key(missing), Entry::Baking(receiver));
        }
        false
    }

    pub(super) fn get(&self, ty: &TerrainFoliageType) -> Baked {
        match self.entries.get(&key(ty)) {
            Some(Entry::Ready(baked, _)) if ty.has_billboards() => baked.clone(),
            _ => None,
        }
    }

    /// Forgets pictures that no terrain on the GPU holds.
    pub(super) fn prune(&mut self) {
        self.entries.retain(|_, entry| match entry {
            Entry::Baking(_) => true,
            Entry::Ready(baked, _) => baked.as_ref().is_some_and(|b| Arc::strong_count(b) > 1),
        });
    }

    /// Forgets pictures whose files changed. The files of an unfinished one are not known yet.
    pub(super) fn reload(&mut self, changed: impl Fn(&HashSet<String>) -> bool) {
        self.entries.retain(|_, entry| match entry {
            Entry::Baking(_) => false,
            Entry::Ready(_, dependencies) => !changed(dependencies),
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

    fn wait(cache: &mut BillboardCache, project: &OpenProject, types: &[TerrainFoliageType]) {
        while !cache.ready(&project.assets, &project.resource_handle(), types) {
            std::thread::yield_now();
        }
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

        // Only the pictures held by a terrain stay.
        cache.prune();
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.get(&types[1]).is_some());
        std::fs::remove_dir_all(root).unwrap();
    }
}
