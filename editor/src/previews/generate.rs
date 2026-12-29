//! A pass owns its hash memo and a single outstanding request to the render thread.
use super::cache::{self, Entry, Index};
use super::project::{Event, Prepared, RenderRequest, Surface};
use crate::viewport::image_loader::{DecodedImage, normal_texture_chain};
use crate::viewport::model_loader::build_normal_chains;
use crate::viewport::render::slot_texture_role;
use engine_assets::{AssetError, Assets, decode_png};
use engine_files::VirtualPath;
use engine_render::{CapturedImage, TextureRole};
use engine_scene::{MaterialAsset, ShaderAsset, ShaderSchema};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read};
use std::path::PathBuf;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Pass {
    pub root: PathBuf,
    pub retained: Index,
    // Written images not yet committed to index.json. Only workers lock this map.
    pub unpublished: Arc<Mutex<Index>>,
    pub pending: BTreeSet<String>,
    pub pngs: Vec<String>,
    pub visible: Arc<Mutex<Vec<String>>>,
    pub cancel: Arc<AtomicBool>,
    pub events: flume::Sender<Event>,
}

struct Inputs {
    assets: Assets,
    hashes: HashMap<String, Result<String, String>>,
    png_set: String,
}

impl Inputs {
    fn file(&self, path: &str) -> Result<PathBuf, String> {
        let path = VirtualPath::parse(path).map_err(|e| e.to_string())?;
        let mut file = self.assets.root().to_owned();
        for part in path.as_str().split('/') {
            file.push(part);
            match file.symlink_metadata() {
                Ok(meta) if crate::project_cache::is_link(&meta) => {
                    return Err(format!("{path}: linked asset"));
                }
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(format!("{path}: {e}"));
                }
                _ => {}
            }
        }
        Ok(file)
    }

    fn regular_file(&self, path: &str) -> Result<PathBuf, String> {
        let file = self.file(path)?;
        if !file
            .metadata()
            .map_err(|e| format!("{path}: {e}"))?
            .is_file()
        {
            return Err(format!("{path}: expected a regular asset file"));
        }
        Ok(file)
    }

    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(self.regular_file(path)?).map_err(|e| format!("{path}: {e}"))
    }

    fn hash(&mut self, path: &str, fresh: bool) -> Result<String, String> {
        if !fresh && let Some(result) = self.hashes.get(path) {
            return result.clone();
        }
        let file = self.regular_file(path)?;
        let result = (|| -> io::Result<String> {
            let mut input = std::fs::File::open(file)?;
            let mut hasher = blake3::Hasher::new();
            let mut buf = [0; 65536];
            loop {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
            Ok(hasher.finalize().to_hex().to_string())
        })()
        .map_err(|e| format!("{path}: {e}"));
        self.hashes.insert(path.to_owned(), result.clone());
        result
    }

    // Cache hits share the pass memo. New captures always recheck the files and
    // candidate resolution, even if file lengths and timestamps haven't changed.
    fn matches(&mut self, path: &str, old: &Entry, fresh: bool) -> bool {
        if !old.valid(path) || self.hash(path, fresh).as_ref() != Ok(&old.source) {
            return false;
        }
        if super::project::fbx(path) {
            let lod = format!("{path}.lod.toml");
            if self
                .file(&lod)
                .and_then(|p| p.try_exists().map_err(|e| e.to_string()))
                .ok()
                != Some(old.dependencies.contains_key(&lod))
            {
                return false;
            }
            if fresh || old.png_set.as_ref() != Some(&self.png_set) {
                let Ok(paths) = self.assets.model_dependencies(path) else {
                    return false;
                };
                let actual: BTreeSet<_> = paths.iter().map(|p| p.trim_start_matches('/')).collect();
                let recorded = old
                    .dependencies
                    .keys()
                    .map(String::as_str)
                    .filter(|p| *p != lod)
                    .collect();
                if actual != recorded {
                    return false;
                }
            }
        }
        old.dependencies
            .iter()
            .all(|(dep, expected)| self.hash(dep, fresh).as_ref() == Ok(expected))
    }

    fn prepare(
        &mut self,
        path: &str,
        cancel: &AtomicBool,
    ) -> Result<Option<(Entry, Prepared)>, String> {
        let source;
        let mut dependencies = BTreeMap::new();
        let mut png_set = None;
        let item = if super::project::fbx(path) {
            self.regular_file(path)?;
            let (model, mut hashes) = match self.assets.load_model_with_hashes(path, cancel) {
                Ok(loaded) => loaded,
                // A motion-only FBX has no geometry to preview. Only skip a valid clip.
                Err(AssetError::Decode { .. })
                    if self
                        .assets
                        .is_animation_only_fbx(path, cancel)
                        .unwrap_or(false) =>
                {
                    return Ok(None);
                }
                Err(error) => return Err(error.to_string()),
            };
            source = hashes
                .remove(&format!("/{path}"))
                .ok_or("missing model hash")?
                .to_hex()
                .to_string();
            for (dep, hash) in hashes {
                dependencies.insert(
                    dep.trim_start_matches('/').to_owned(),
                    hash.to_hex().to_string(),
                );
            }
            let chains = build_normal_chains(&model)?;
            png_set = Some(self.png_set.clone());
            Prepared::Model(Box::new(model), chains)
        } else {
            let text = |path| String::from_utf8(self.read(path)?).map_err(|e| e.to_string());
            let material = text(path)?;
            source = cache::hash(material.as_bytes());
            let asset = MaterialAsset::parse(path, &material).map_err(|e| e.to_string())?;
            let shader = if let Some(dep) = &asset.shader {
                let dep = dep.as_str();
                let code = text(dep)?;
                dependencies.insert(dep.to_owned(), cache::hash(code.as_bytes()));
                Some(ShaderAsset::parse(dep, &code).map_err(|e| e.to_string())?)
            } else {
                None
            };
            let schema = shader
                .as_ref()
                .map_or_else(ShaderSchema::lit, ShaderAsset::layout);
            let resolved = asset.resolve(&schema);
            let mut textures = Vec::new();
            for (slot, entry) in resolved.textures.iter().enumerate() {
                let Some((dep, space)) = entry else { continue };
                let dep = dep.as_str();
                if !dep
                    .rsplit_once('.')
                    .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("png"))
                {
                    return Err(format!("{dep}: expected PNG texture"));
                }
                let bytes = self.read(dep)?;
                let hash = cache::hash(&bytes);
                if let Some(previous) = dependencies.insert(dep.to_owned(), hash.clone())
                    && previous != hash
                {
                    return Err(format!("{dep}: texture changed during preparation"));
                }
                let data = decode_png(&bytes).map_err(|e| format!("{dep}: {e}"))?;
                let role = slot_texture_role(&schema, slot);
                let image = match role {
                    TextureRole::Normal => normal_texture_chain(&data)?,
                    TextureRole::Color => DecodedImage::Texture(data),
                };
                textures.push((slot, *space, role, image));
            }
            Prepared::Material(Box::new(Surface {
                resolved,
                schema,
                shader: shader.as_ref().map(crate::materials::surface_source),
                textures,
            }))
        };
        Ok(Some((Entry::new(source, dependencies, png_set), item)))
    }
}

fn next(pending: &mut BTreeSet<String>, visible: &Mutex<Vec<String>>) -> Option<String> {
    if let Ok(priority) = visible.lock() {
        for path in priority.iter() {
            if let Some(path) = pending.take(path) {
                return Some(path);
            }
        }
    }
    pending.pop_first()
}

impl Pass {
    fn send(&self, event: Event) -> bool {
        !self.cancel.load(Ordering::Acquire) && self.events.send(event).is_ok()
    }

    fn capture(&self, item: Prepared) -> Result<CapturedImage, String> {
        let (reply, rx) = flume::bounded(1);
        if !self.send(Event::Render(RenderRequest {
            item,
            reply,
            cancel: self.cancel.clone(),
        })) {
            return Err("cancelled".into());
        }
        // An unread Render holds its own reply sender in our event queue. Dropping
        // the UI receiver alone cannot wake us. The interval only polls cancellation.
        while !self.cancel.load(Ordering::Acquire) {
            match rx.recv_timeout(std::time::Duration::from_millis(50)) {
                Ok(result) => return result,
                Err(flume::RecvTimeoutError::Timeout) => continue,
                Err(flume::RecvTimeoutError::Disconnected) => break,
            }
        }
        Err("preview capture cancelled".into())
    }

    fn process(
        &self,
        inputs: &mut Inputs,
        path: &str,
        index: &mut Index,
        unpublished: &mut Index,
    ) -> Result<bool, String> {
        let disk = index.remove(path);
        // An interrupted pass may have a newer PNG, even if the UI never saw Ready.
        // Revalidate both candidates before exposing either one to the grid.
        for old in unpublished.get(path).into_iter().chain(disk.as_ref()) {
            if !inputs.matches(path, old, false) || cache::load(&self.root, path, old).is_err() {
                continue;
            }
            let mut entry = old.clone();
            if entry.png_set.is_some() {
                entry.png_set = Some(inputs.png_set.clone());
            }
            let changed = disk.as_ref() != Some(&entry);
            self.send(Event::Ready(path.to_owned(), entry.clone(), None));
            index.insert(path.to_owned(), entry);
            return Ok(changed);
        }
        let Some((mut entry, item)) = inputs.prepare(path, &self.cancel)? else {
            unpublished.remove(path);
            return Ok(disk.is_some());
        };
        let image = self.capture(item)?;
        let bytes = entry.encode(path, &image)?;
        if !inputs.matches(path, &entry, true) {
            return Err("asset changed during capture".into());
        }
        let fallback = match cache::save_image(&self.root, &entry, &bytes, &self.cancel) {
            Ok(()) => {
                unpublished.insert(path.to_owned(), entry.clone());
                index.insert(path.to_owned(), entry.clone());
                None
            }
            Err(e) => {
                self.send(Event::Error(format!("{}: {e}", self.root.display())));
                Some(image)
            }
        };
        self.send(Event::Ready(path.to_owned(), entry, fallback));
        Ok(true)
    }

    pub fn run(mut self) {
        let mut index = match cache::index(&self.root) {
            Ok(index) => index,
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    self.send(Event::Error(format!("preview-cache/index.json: {e}")));
                }
                Index::new()
            }
        };
        // An interrupted pass may have already delivered cards before its index checkpoint.
        // Carry those entries forward so pruning cannot remove their images.
        let mut dirty = false;
        index.retain(|p, _| {
            let keep = self.pending.contains(p)
                || self.retained.get(p).is_some_and(|e| !e.image.is_empty());
            dirty |= !keep;
            keep
        });
        for (path, entry) in std::mem::take(&mut self.retained) {
            if !entry.image.is_empty() && index.get(&path) != Some(&entry) {
                index.insert(path, entry);
                dirty = true;
            }
        }
        let mut unpublished = self.unpublished.lock().unwrap_or_else(|e| e.into_inner());
        unpublished.retain(|path, _| self.pending.contains(path) || index.contains_key(path));
        let mut inputs = Inputs {
            assets: Assets::new(self.root.join("Assets")),
            hashes: HashMap::new(),
            png_set: cache::hash(self.pngs.join("\0").as_bytes()),
        };
        let total = self.pending.len();
        let mut writes = 0;
        while let Some(path) = next(&mut self.pending, &self.visible) {
            if !self.send(Event::Checking(
                path.clone(),
                total - self.pending.len() - 1,
                total,
            )) {
                return;
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                self.process(&mut inputs, &path, &mut index, &mut unpublished)
            }))
            .unwrap_or_else(|_| Err("preview preparation failed".into()));
            if self.cancel.load(Ordering::Acquire) {
                return;
            }
            match result {
                Ok(true) => {
                    dirty = true;
                    writes += 1;
                }
                Ok(false) => {}
                Err(error) => {
                    dirty = true;
                    self.send(Event::Error(format!("{path}: {error}")));
                }
            }
            if writes >= 32 && !self.pending.is_empty() {
                if cache::publish(&self.root, &index, &self.cancel, false).is_ok() {
                    unpublished.retain(|path, _| self.pending.contains(path));
                }
                writes = 0;
            }
        }
        if dirty && let Err(e) = cache::publish(&self.root, &index, &self.cancel, true) {
            self.send(Event::Error(format!("preview-cache: {e}")));
        } else {
            unpublished.clear();
        }
        self.send(Event::Done);
    }
}
