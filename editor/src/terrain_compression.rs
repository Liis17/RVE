//! Session-only material preview. A single worker owns the bounded content cache.
use crate::{
    project::OpenProject,
    terrain_edit::{EditorTerrain, EditorTerrains, TerrainRegistryId},
};
use engine_assets::{
    Assets, TextureData, decode_png,
    lit::{LitMap, LitTexture, MAX_LIT_BYTES},
};
use engine_render::{CookedLayer, Renderer, TerrainFrame, TerrainId, TerrainPreviewStep};
use engine_scene_render::{
    TerrainLayerMap, TerrainLayerMaps,
    compression::{compress, prepare, recipe},
    terrain_render_desc,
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

// The recipe identifies source pixels. Distinct recipes can produce identical KTX2 payloads.
struct Encoded {
    recipes: HashMap<blake3::Hash, blake3::Hash>,
    unique: Cache,
    remaining: usize,
}

impl Encoded {
    fn new(limit: usize) -> Self {
        Self {
            recipes: HashMap::new(),
            unique: Cache::new(),
            remaining: limit,
        }
    }

    fn insert(&mut self, key: blake3::Hash, tex: LitTexture) -> Result<blake3::Hash, String> {
        // Format, dimensions and blocks determine every byte of our canonical KTX2.
        let mut hash = blake3::Hasher::new();
        hash.update(&tex.map().vk_format().to_le_bytes());
        hash.update(&tex.width().to_le_bytes());
        hash.update(&tex.height().to_le_bytes());
        let content = hash.update(tex.blocks()).finalize();
        if let std::collections::hash_map::Entry::Vacant(entry) = self.unique.entry(content) {
            self.remaining = self
                .remaining
                .checked_sub(tex.blocks().len())
                .ok_or("preview maps exceed 512 MiB")?;
            entry.insert(tex);
        }
        self.recipes.insert(key, content);
        Ok(content)
    }

    fn encode(
        &mut self,
        cache: &Cache,
        map: LitMap,
        t: &TextureData,
    ) -> Result<blake3::Hash, String> {
        let key = recipe(map, t);
        if let Some(&hit) = self.recipes.get(&key) {
            return Ok(hit);
        }
        let tex = if let Some(hit) = cache.get(&key) {
            hit.clone()
        } else {
            compress(map, t)?.ok_or("invalid normal")?
        };
        self.insert(key, tex)
    }

    fn discard_normals(&mut self) {
        self.unique.retain(|_, tex| {
            if tex.map() == LitMap::Normal {
                self.remaining += tex.blocks().len();
                false
            } else {
                true
            }
        });
        self.recipes
            .retain(|_, hash| self.unique.contains_key(hash));
    }
}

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

pub(crate) fn dimensions(
    assets: &Assets,
    path: &str,
    created: Option<&[u8]>,
) -> Result<[u32; 2], String> {
    if let Some(bytes) = created {
        engine_assets::png_dimensions(bytes).map_err(|e| format!("{path}: {e}"))
    } else {
        assets
            .texture_dimensions(path)
            .map_err(|e| format!("{path}: {e}"))
    }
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
        let probe = |p: &str| dimensions(assets, p, self.created.get(p).map(Vec::as_slice));
        let mut size = [0; 2];
        for path in sources(&self.desc) {
            check()?;
            let [w, h] = probe(path)?;
            size = [size[0].max(w), size[1].max(h)];
        }
        let mut used = Encoded::new(MAX_LIT_BYTES);
        let mut slots = HashMap::new();
        let meta = prepare(&self.desc.layers, size, load, |id, map, t| {
            check()?;
            slots.insert((id, map), used.encode(cache, map, t)?);
            Ok(())
        })?;
        if !meta.bc5 {
            used.discard_normals();
        }
        let mut layers = Vec::new();
        for (layer, (id, has_height, mean)) in self.desc.layers.iter().zip(meta.layers) {
            check()?;
            let texture = |map| used.unique[&slots[&(id, map)]].clone();
            let cooked = CookedLayer {
                albedo: texture(LitMap::Base),
                normal: meta.bc5.then(|| texture(LitMap::Normal)),
                height: texture(LitMap::Occlusion),
                mean,
                has_height,
            };
            layers.push(TerrainLayerMap::from_cooked(
                cooked,
                layer.normal.as_deref(),
                load,
            )?);
        }
        let mut cards = HashMap::<_, Vec<u8>>::new();
        let mut paths = HashMap::new();
        for ty in &self.desc.foliage_types {
            if ty.kind == Some(TerrainFoliageKind::Card)
                && let Some(p) = &ty.texture
            {
                check()?;
                let hash = match paths.get(p) {
                    Some(&hash) => hash,
                    None => {
                        let [w, h] = probe(p)?;
                        LitTexture::validate_dimensions(w, h).map_err(|e| format!("{p}: {e}"))?;
                        let hash = used.encode(cache, LitMap::Base, &load(p)?)?;
                        paths.insert(p, hash);
                        hash
                    }
                };
                cards.entry(hash).or_default().push(ty.id);
            }
        }
        let cards = cards
            .into_iter()
            .map(|(hash, ids)| (ids, used.unique[&hash].clone()))
            .collect();
        cache.retain(|key, t| {
            if used.recipes.contains_key(key) {
                return false;
            }
            if let Some(left) = used.remaining.checked_sub(t.blocks().len()) {
                used.remaining = left;
                true
            } else {
                false
            }
        });
        cache.extend(
            used.recipes
                .into_iter()
                .map(|(key, hash)| (key, used.unique[&hash].clone())),
        );
        Ok(Prepared {
            maps: TerrainLayerMaps {
                size,
                layers,
                warnings: vec![],
            },
            cards,
            decoded: None,
            bc5: meta.bc5,
        })
    }
}

struct Prepared {
    maps: TerrainLayerMaps,
    cards: Vec<(Vec<u8>, LitTexture)>,
    decoded: Option<Vec<u8>>,
    bc5: bool,
}

impl Prepared {
    fn decode(mut self, step: TerrainPreviewStep) -> Result<Self, String> {
        self.decoded = Some(match step {
            TerrainPreviewStep::DecodeLayer { layer: index, role } => {
                let layer = &self.maps.layers[index];
                layer
                    .cooked
                    .as_ref()
                    .unwrap()
                    .decode_slice(role, layer.normal.as_deref())
                    .map_err(|e| e.to_string())?
            }
            TerrainPreviewStep::DecodeCard(index) => self.cards[index].1.rgba(),
            _ => unreachable!("only fallback requests go to the decoder"),
        });
        Ok(self)
    }
}

struct Job<Id> {
    key: Key,
    id: Id,
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<(Cache, Result<Prepared, String>)>,
}

impl<Id> Job<Id> {
    fn spawn(
        key: Key,
        id: Id,
        mut cache: Cache,
        work: impl FnOnce(&mut Cache, &AtomicBool) -> Result<Prepared, String> + Send + 'static,
    ) -> Result<Self, String> {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let handle = std::thread::Builder::new()
            .name("terrain-textures".into())
            .spawn(move || {
                let result = work(&mut cache, &stop);
                if stop.load(Ordering::Relaxed) {
                    return (Cache::new(), Err("cancelled".into()));
                }
                (cache, result)
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            key,
            id,
            cancel,
            handle,
        })
    }
}

pub(crate) struct Preview<Id = TerrainId> {
    enabled: std::collections::HashSet<Key>,
    ready: HashMap<Key, (Id, bool)>,
    failed: HashMap<Key, (Id, String)>,
    job: Option<Job<Id>>,
    upload: Option<(Key, Id, Prepared)>,
    cache: Cache,
}

impl<Id> Default for Preview<Id> {
    fn default() -> Self {
        Self {
            enabled: Default::default(),
            ready: HashMap::new(),
            failed: HashMap::new(),
            job: None,
            upload: None,
            cache: Cache::new(),
        }
    }
}

impl<Id: Copy> Preview<Id> {
    fn suspend(&mut self, mut release: impl FnMut(Id)) {
        if let Some(job) = &self.job
            && !job.cancel.swap(true, Ordering::Relaxed)
        {
            release(job.id);
        }
        if let Some((_, id, _)) = self.upload.take() {
            release(id);
        }
        for (_, (id, _)) in self.ready.drain() {
            release(id);
        }
    }

    pub fn reset(&mut self, release: impl FnMut(Id)) {
        self.suspend(release);
        self.enabled.clear();
        self.failed.clear();
        self.cache.clear();
    }

    // Run on update even when render_scene_frame will return early. No wait on a live worker.
    pub fn poll(&mut self, drawable: bool, mut release: impl FnMut(Id)) -> bool {
        if !drawable {
            self.suspend(&mut release);
        }
        let finished = self.job.as_ref().is_some_and(|j| j.handle.is_finished());
        if finished {
            let job = self.job.take().unwrap();
            let (cache, result) = job
                .handle
                .join()
                .unwrap_or_else(|_| (Cache::new(), Err("texture worker failed".into())));
            if !job.cancel.load(Ordering::Relaxed) {
                if !cache.is_empty() {
                    self.cache = cache;
                }
                match result {
                    Ok(data) => self.upload = Some((job.key, job.id, data)),
                    Err(e) => {
                        release(job.id);
                        self.failed.insert(job.key, (job.id, e));
                    }
                }
            }
        }
        drawable && (finished || self.job.is_some() || self.upload.is_some())
    }
}

impl Preview {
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
            && !job.cancel.swap(true, Ordering::Relaxed)
        {
            let _ = renderer.clear_terrain_preview(job.id);
        }
        if let Some((key, id, mut data)) = self.upload.take() {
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
                                .advance_terrain_preview(
                                    id,
                                    &desc,
                                    &data.cards,
                                    data.decoded.as_deref(),
                                )
                                .map_err(|e| e.to_string())
                        });
                match result {
                    Ok(TerrainPreviewStep::Complete) => {
                        self.ready.insert(key, (id, data.bc5));
                    }
                    Ok(TerrainPreviewStep::Uploaded) => {
                        data.decoded = None;
                        self.upload = Some((key, id, data));
                    }
                    Ok(step) => {
                        match Job::spawn(key, id, Cache::new(), move |_, _| data.decode(step)) {
                            Ok(job) => self.job = Some(job),
                            Err(e) => {
                                let _ = renderer.clear_terrain_preview(id);
                                self.failed.insert(key, (id, e));
                            }
                        }
                    }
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
                let cache = std::mem::take(&mut self.cache);
                let assets = Assets::with_resources(project.resource_handle());
                match Job::spawn(key, id, cache, move |cache, stop| {
                    input.run(&assets, cache, stop)
                }) {
                    Ok(job) => self.job = Some(job),
                    Err(e) => {
                        self.failed.insert(key, (id, e));
                    }
                }
                break;
            }
        }
        for frame in frames {
            frame.compressed_preview = self.ready.values().any(|(id, _)| *id == frame.id);
        }
    }
}

impl<Id> Drop for Preview<Id> {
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
    use engine_render::TerrainArrayRole;
    use engine_terrain::{Terrain, TerrainLayer};

    #[test]
    fn discarded_normals_and_identical_outputs_only_charge_live_blocks() {
        let mut used = Encoded::new(32);
        let normal = LitTexture::new(LitMap::Normal, 1, 1, vec![0; 16]).unwrap();
        let color = LitTexture::new(LitMap::Base, 1, 1, vec![0; 16]).unwrap();
        let card = LitTexture::new(LitMap::Base, 1, 1, vec![1; 16]).unwrap();
        used.insert(blake3::hash(b"normal"), normal).unwrap();
        let hash = used.insert(blake3::hash(b"base"), color.clone()).unwrap();
        assert_eq!(
            used.insert(blake3::hash(b"other recipe"), color).unwrap(),
            hash
        );
        assert!(used.insert(blake3::hash(b"card"), card.clone()).is_err());
        used.discard_normals();
        used.insert(blake3::hash(b"card"), card).unwrap();
        assert_eq!(used.remaining, 0);
        assert_eq!(used.unique.len(), 2);
        assert_eq!(used.recipes.len(), 3);
    }

    #[test]
    fn oversized_unsaved_card_is_rejected_by_header_before_png_decode() {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "earth", "/ground.png")]);
        let mut card = engine_terrain::TerrainFoliageType::new(1, "grass");
        card.kind = Some(TerrainFoliageKind::Card);
        card.texture = Some("/grass.png".into());
        desc.foliage_types.push(card);
        let mut header = Vec::new();
        drop(
            png::Encoder::new(&mut header, 10240, 10240)
                .write_header()
                .unwrap(),
        );
        header.truncate(33);
        let created = [
            (
                "/ground.png".into(),
                crate::terrain_edit::grey_albedo_png().unwrap(),
            ),
            ("/grass.png".into(), header),
        ]
        .into();
        let result = Input { desc, created }.run(
            &Assets::new("unused"),
            &mut Cache::new(),
            &AtomicBool::new(false),
        );
        assert!(matches!(result, Err(e) if e.contains("/grass.png") && e.contains("mip chain")));
    }

    #[test]
    fn preview_groups_repeated_cards_and_decodes_only_requested_chains() {
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "earth", "/ground.png")]);
        for (id, name) in [(1, "/a.png"), (2, "/a.png"), (3, "/b.png")] {
            let mut ty = engine_terrain::TerrainFoliageType::new(id, "grass");
            ty.kind = Some(TerrainFoliageKind::Card);
            ty.texture = Some(name.into());
            desc.foliage_types.push(ty);
        }
        let png = crate::terrain_edit::grey_albedo_png().unwrap();
        let created = ["/ground.png", "/a.png", "/b.png"]
            .into_iter()
            .map(|p| (p.to_owned(), png.clone()))
            .collect();
        let mut data = Input { desc, created }
            .run(
                &Assets::new("unused"),
                &mut Cache::new(),
                &AtomicBool::new(false),
            )
            .unwrap();
        assert_eq!(data.cards.len(), 1);
        assert_eq!(data.cards[0].0, [1, 2, 3]);
        let c = data.maps.layers[0].cooked.clone().unwrap();
        assert!(data.decoded.is_none());
        for (step, expected) in [
            (
                TerrainPreviewStep::DecodeLayer {
                    layer: 0,
                    role: TerrainArrayRole::Albedo,
                },
                c.albedo.rgba(),
            ),
            (
                TerrainPreviewStep::DecodeLayer {
                    layer: 0,
                    role: TerrainArrayRole::Height,
                },
                c.height.red().unwrap(),
            ),
            (TerrainPreviewStep::DecodeCard(0), c.albedo.rgba()),
        ] {
            data = data.decode(step).unwrap();
            assert_eq!(data.decoded.take().unwrap(), expected);
        }
        // A device can still sample BC5 directly. Negative Z instead requires RGBA mips.
        assert!(
            data.maps.layers[0]
                .cooked
                .as_ref()
                .unwrap()
                .normal
                .is_some()
        );
        data.maps.layers[0].cooked.as_mut().unwrap().normal = None;
        let pixels = [128, 128, 0, 255].repeat(256 * 256);
        let chain = engine_render::NormalMipChain::build(256, 256, &pixels).unwrap();
        data.maps.layers[0].normal = Some(pixels);
        data = data
            .decode(TerrainPreviewStep::DecodeLayer {
                layer: 0,
                role: TerrainArrayRole::Normal,
            })
            .unwrap();
        assert_eq!(data.decoded.unwrap(), chain.data());
    }

    #[test]
    fn hiding_cancels_without_waiting_and_reset_discards_a_late_result() {
        let mut preview = Preview::<u32>::default();
        let key = (TerrainRegistryId::default(), 1);
        preview.enabled.insert(key);
        let (send, recv) = std::sync::mpsc::channel();
        preview.job = Some(
            Job::spawn(key, 42, Cache::new(), move |_, stop| {
                recv.recv().unwrap();
                assert!(stop.load(Ordering::Relaxed));
                Err("stale error".into())
            })
            .unwrap(),
        );
        let mut retired = vec![];
        assert!(preview.poll(true, |_| unreachable!()));
        assert!(!preview.poll(false, |id| retired.push(id)));
        assert_eq!(retired, [42]);
        assert!(preview.enabled.contains(&key));
        assert!(!preview.poll(false, |_| unreachable!()));
        preview.reset(|_| unreachable!());
        assert!(preview.enabled.is_empty());
        send.send(()).unwrap();
        while !preview.job.as_ref().unwrap().handle.is_finished() {
            std::thread::yield_now();
        }
        assert!(!preview.poll(false, |_| unreachable!()));
        assert!(preview.failed.is_empty() && preview.job.is_none() && preview.upload.is_none());
        assert!(!preview.poll(true, |_| unreachable!()));
        preview.enabled.insert(key);
        preview.ready.insert(key, (43, true));
        preview.reset(|id| retired.push(id));
        assert_eq!(retired, [42, 43]);
        assert!(preview.ready.is_empty());
    }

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
