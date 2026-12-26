//! Session-only material preview. A single worker owns the bounded content cache.
use crate::{
    project::OpenProject,
    terrain_edit::{EditorTerrain, EditorTerrains, TerrainRegistryId},
};
use engine_assets::{
    Assets, TextureData, decode_png,
    lit::{LitMap, LitTexture, MAX_LIT_BYTES},
};
use engine_render::{CookedLayer, Renderer, TerrainFrame, TerrainId};
use engine_scene_render::{
    TerrainImage, TerrainLayerMap, TerrainLayerMaps,
    compression::{compress, prepare, recipe},
    terrain_normal, terrain_render_desc,
};
use engine_terrain::{TerrainDesc, TerrainFoliageKind};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
};

type Key = (TerrainRegistryId, u64);
type Cache = HashMap<blake3::Hash, LitTexture>;

struct Input {
    desc: TerrainDesc,
    created: HashMap<String, Vec<u8>>,
}

pub(crate) fn sources(desc: &TerrainDesc) -> impl Iterator<Item = &str> {
    desc.layers.iter().flat_map(|l| {
        [
            Some(l.albedo.as_str()),
            l.normal.as_deref(),
            l.height.as_deref(),
        ]
        .into_iter()
        .flatten()
    })
}

impl Input {
    fn capture(entry: &EditorTerrain) -> Result<Self, String> {
        let desc = entry.terrain().desc().clone();
        let mut created = HashMap::new();
        let mut remaining = MAX_LIT_BYTES;
        for p in sources(&desc).chain(
            desc.foliage_types
                .iter()
                .filter(|t| t.kind == Some(TerrainFoliageKind::Card))
                .filter_map(|t| t.texture.as_deref()),
        ) {
            if !created.contains_key(p)
                && let Some(bytes) = entry.created_file(p)
            {
                remaining = remaining
                    .checked_sub(bytes.len())
                    .ok_or("unsaved terrain maps exceed 512 MiB")?;
                created.insert(p.to_owned(), bytes.to_vec());
            }
        }
        Ok(Self { desc, created })
    }

    fn run(
        self,
        assets: &Assets,
        cache: &mut Cache,
        cancel: &AtomicBool,
    ) -> Result<Prepared, String> {
        let check = || {
            if cancel.load(Ordering::Relaxed) {
                Err("cancelled".to_owned())
            } else {
                Ok(())
            }
        };
        let load = |p: &str| {
            check()?;
            if let Some(b) = self.created.get(p) {
                decode_png(b)
            } else {
                assets.load_texture(p).map_err(|e| format!("{p}: {e}"))
            }
        };
        let mut size = [0; 2];
        for path in sources(&self.desc) {
            let t = load(path)?;
            size = [size[0].max(t.width), size[1].max(t.height)];
        }
        let mut used = HashMap::new();
        let mut remaining = MAX_LIT_BYTES;
        let mut encode = |map, t: &TextureData| -> Result<LitTexture, String> {
            check()?;
            let key = recipe(map, t);
            if let Some(hit) = used.get(&key) {
                return Ok(LitTexture::clone(hit));
            }
            let tex = if let Some(hit) = cache.get(&key).cloned() {
                hit
            } else {
                compress(map, t)?.ok_or("invalid normal")?
            };
            remaining = remaining
                .checked_sub(tex.blocks().len())
                .ok_or("preview maps exceed 512 MiB")?;
            used.insert(key, tex.clone());
            Ok(tex)
        };
        let mut slots = HashMap::new();
        let meta = prepare(&self.desc.layers, size, load, |id, map, t| {
            slots.insert((id, map), encode(map, t)?);
            Ok(())
        })?;
        let mut layers = Vec::new();
        for (layer, (id, has_height, mean)) in self.desc.layers.iter().zip(meta.layers) {
            let normal = if !meta.bc5
                && let Some(path) = &layer.normal
            {
                let t = load(path)?;
                Some(terrain_normal(
                    TerrainImage {
                        size: [t.width, t.height],
                        rgba: &t.rgba,
                    },
                    size,
                )?)
            } else {
                None
            };
            let cooked = CookedLayer {
                albedo: slots.remove(&(id, LitMap::Base)).unwrap(),
                normal: meta
                    .bc5
                    .then(|| slots.remove(&(id, LitMap::Normal)).unwrap()),
                height: slots.remove(&(id, LitMap::Occlusion)).unwrap(),
                mean,
                has_height,
            };
            layers.push(TerrainLayerMap {
                cooked: Some(cooked),
                albedo: vec![],
                normal,
                height: None,
            });
        }
        let mut cards = vec![];
        for ty in &self.desc.foliage_types {
            if ty.kind == Some(TerrainFoliageKind::Card)
                && let Some(p) = &ty.texture
            {
                cards.push((ty.id, encode(LitMap::Base, &load(p)?)?));
            }
        }
        cache.retain(|key, t| {
            if used.contains_key(key) {
                return false;
            }
            if let Some(left) = remaining.checked_sub(t.blocks().len()) {
                remaining = left;
                true
            } else {
                false
            }
        });
        cache.extend(used);
        Ok(Prepared {
            maps: TerrainLayerMaps {
                size,
                layers,
                warnings: vec![],
            },
            cards,
            bc5: meta.bc5,
        })
    }
}

struct Prepared {
    maps: TerrainLayerMaps,
    cards: Vec<(u8, LitTexture)>,
    bc5: bool,
}

struct Job {
    key: Key,
    id: TerrainId,
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<(Cache, Result<Prepared, String>)>,
}

#[derive(Default)]
pub(crate) struct Preview {
    enabled: std::collections::HashSet<Key>,
    ready: HashMap<Key, (TerrainId, bool)>,
    failed: HashMap<Key, (TerrainId, String)>,
    job: Option<Job>,
    upload: Option<(Key, TerrainId, Prepared)>,
    cache: Cache,
    pending: bool,
}

impl Preview {
    pub fn pending(&self) -> bool {
        self.pending
    }

    pub fn inspector(&mut self, ui: &mut egui::Ui, key: Key, playing: bool) {
        let mut enabled = self.enabled.contains(&key);
        ui.add_enabled_ui(!playing, |ui| {
            ui.horizontal(|ui| {
                ui.label("Scene textures");
                ui.selectable_value(&mut enabled, false, "Original");
                ui.selectable_value(&mut enabled, true, "Compressed");
            })
        });
        if enabled {
            self.enabled.insert(key);
            if playing {
                ui.label("Play uses original textures");
            } else if let Some((_, error)) = self.failed.get(&key) {
                ui.colored_label(ui.visuals().error_fg_color, error);
                if ui.button("Retry").clicked() {
                    self.failed.remove(&key);
                }
            } else if let Some((_, bc5)) = self.ready.get(&key) {
                ui.label(if *bc5 {
                    "Compressed textures ready"
                } else {
                    "Negative Z — original normals retained"
                });
            } else {
                ui.label(if self.upload.as_ref().is_some_and(|(k, _, _)| *k == key) {
                    "Uploading textures…"
                } else {
                    "Waiting for terrain or compressing…"
                });
            }
        } else {
            self.enabled.remove(&key);
            self.failed.remove(&key);
        }
    }

    fn retain_manifest_slots(&mut self, entries: &EditorTerrains) {
        self.enabled.retain(|(registry, slot)| {
            *registry == entries.registry_id && entries.by_slot(*slot).is_some()
        });
    }

    pub fn sync(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        entries: &EditorTerrains,
        visible: impl Fn(Key) -> Option<TerrainId>,
        frames: &mut [TerrainFrame],
    ) {
        self.retain_manifest_slots(entries);
        let wanted = |k| self.enabled.contains(&k).then(|| visible(k)).flatten();
        self.failed.retain(|k, (id, _)| wanted(*k) == Some(*id));
        self.ready.retain(|k, (id, _)| {
            if wanted(*k) == Some(*id) {
                true
            } else {
                let _ = renderer.clear_terrain_preview(*id);
                false
            }
        });
        if let Some(job) = &self.job
            && wanted(job.key) != Some(job.id)
        {
            job.cancel.store(true, Ordering::Relaxed)
        }
        if self
            .job
            .as_ref()
            .is_some_and(|job| job.handle.is_finished())
        {
            let Job {
                key,
                id,
                handle,
                cancel,
            } = self.job.take().unwrap();
            let (cache, result) = handle
                .join()
                .unwrap_or_else(|_| (Cache::new(), Err("texture worker failed".into())));
            self.cache = cache;
            if !cancel.load(Ordering::Relaxed) && wanted(key) == Some(id) {
                match result {
                    Ok(data) => self.upload = Some((key, id, data)),
                    Err(e) => {
                        self.failed.insert(key, (id, e));
                    }
                }
            }
        }
        if let Some((key, id, data)) = self.upload.take() {
            if wanted(key) != Some(id) {
                let _ = renderer.clear_terrain_preview(id);
            } else {
                let entry = entries.by_slot(key.1).unwrap();
                let mut layers = vec![];
                let result =
                    terrain_render_desc(entry.terrain().desc(), &data.maps, 1, &mut layers)
                        .and_then(|mut desc| {
                            // The existing chunk resource already owns the validated foliage schema.
                            desc.foliage_types.clear();
                            renderer
                                .advance_terrain_preview(id, &desc, &data.cards)
                                .map_err(|e| e.to_string())
                        });
                match result {
                    Ok(true) => {
                        self.ready.insert(key, (id, data.bc5));
                    }
                    Ok(false) => self.upload = Some((key, id, data)),
                    Err(e) => {
                        let _ = renderer.clear_terrain_preview(id);
                        self.failed.insert(key, (id, e));
                    }
                }
            }
        }
        if self.job.is_none() && self.upload.is_none() {
            for &key in &self.enabled {
                if self.ready.contains_key(&key) || self.failed.contains_key(&key) {
                    continue;
                }
                let Some(id) = wanted(key) else { continue };
                let input = match Input::capture(entries.by_slot(key.1).unwrap()) {
                    Ok(input) => input,
                    Err(e) => {
                        self.failed.insert(key, (id, e));
                        continue;
                    }
                };
                let mut cache = std::mem::take(&mut self.cache);
                let assets = Assets::with_resources(project.resource_handle());
                let cancel = Arc::new(AtomicBool::new(false));
                let stop = cancel.clone();
                match std::thread::Builder::new()
                    .name("terrain-textures".into())
                    .spawn(move || {
                        let result = input.run(&assets, &mut cache, &stop);
                        (cache, result)
                    }) {
                    Ok(handle) => {
                        self.job = Some(Job {
                            key,
                            id,
                            cancel,
                            handle,
                        })
                    }
                    Err(e) => {
                        self.failed.insert(key, (id, e.to_string()));
                    }
                }
                break;
            }
        }
        self.pending = self.job.is_some() || self.upload.is_some();
        for frame in frames {
            frame.compressed_preview = self.ready.values().any(|(id, _)| *id == frame.id);
        }
    }
}

impl Drop for Preview {
    fn drop(&mut self) {
        if let Some(job) = self.job.take() {
            job.cancel.store(true, Ordering::Relaxed);
            let _ = job.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_terrain::{Terrain, TerrainLayer};
    #[test]
    fn unsaved_source_snapshot_matches_builder_and_is_invalidated_on_undo() {
        let mut entries = EditorTerrains::default();
        let desc = TerrainDesc::new(vec![TerrainLayer::new(0, "earth", "/earth.png")]);
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        let edit = entries
            .creation_edit(
                "earth.rveterrain".into(),
                Terrain::new(desc).unwrap(),
                [("earth.png".into(), png.clone())].into(),
            )
            .unwrap();
        entries.apply_edit(&edit, true).unwrap();
        let input = Input::capture(entries.by_slot(edit.slot()).unwrap()).unwrap();
        let assets = Assets::new("nonexistent");
        let mut cache = Cache::new();
        let result = input
            .run(&assets, &mut cache, &AtomicBool::new(false))
            .unwrap();
        let expected = compress(LitMap::Base, &decode_png(&png).unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(
            result.maps.layers[0]
                .cooked
                .as_ref()
                .unwrap()
                .albedo
                .encode(),
            expected.encode()
        );
        assert_eq!(cache.len(), 3);
        let key = (entries.registry_id, edit.slot());
        let mut preview = Preview::default();
        assert!(!preview.enabled.contains(&key));
        preview.enabled.insert(key);
        preview.retain_manifest_slots(&entries);
        assert!(preview.enabled.contains(&key));
        preview.retain_manifest_slots(&EditorTerrains::default());
        assert!(preview.enabled.is_empty());
        preview.enabled.insert(key);
        let input = Input::capture(entries.by_slot(edit.slot()).unwrap()).unwrap();
        entries.apply_edit(&edit, false).unwrap();
        assert!(entries.by_slot(edit.slot()).is_none());
        preview.retain_manifest_slots(&entries);
        assert!(preview.enabled.is_empty());
        assert!(
            input
                .run(&assets, &mut cache, &AtomicBool::new(true))
                .is_err()
        );
    }
}
