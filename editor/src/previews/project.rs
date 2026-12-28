//! Project grid state. Each pass has private channels, so a late reply cannot cross generations.
use super::cache::{self, Entry, Index};
use super::generate::Pass;
use super::{MAX_PREVIEW_SIDE, MAX_PREVIEWS};
use crate::asset_watch::AssetChanges;
use crate::assets_fs::AssetEntry;
use crate::console::ConsoleLog;
use crate::viewport::image_loader::DecodedImage;

use engine_assets::TextureData;
use engine_render::{CapturedImage, SurfaceShaderSource, TextureRole};
use engine_scene::{ResolvedMaterialAsset, ShaderColorSpace, ShaderSchema};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::thread::JoinHandle;

pub(crate) struct Surface {
    pub resolved: ResolvedMaterialAsset,
    pub schema: ShaderSchema,
    pub shader: Option<SurfaceShaderSource>,
    pub textures: Vec<(usize, ShaderColorSpace, TextureRole, DecodedImage)>,
}

pub(crate) enum Prepared {
    Model(
        Box<engine_assets::Model>,
        HashMap<usize, engine_render::NormalMipChain>,
    ),
    Material(Box<Surface>),
}

pub(crate) struct RenderRequest {
    pub item: Prepared,
    pub cancel: Arc<AtomicBool>,
    pub reply: flume::Sender<Result<CapturedImage, String>>,
}

pub(super) enum Event {
    Checking(String, usize, usize),
    Render(RenderRequest),
    Ready(String, Entry, Option<CapturedImage>),
    Error(String),
    Done,
}

pub(super) fn fbx(path: &str) -> bool {
    extension(path, "fbx")
}
fn extension(path: &str, ext: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext))
}

#[derive(Default, PartialEq)]
struct Inventory {
    paths: BTreeSet<String>,
    pngs: Vec<String>,
}

impl Inventory {
    fn collect(&mut self, tree: &[AssetEntry]) {
        for entry in tree {
            if entry.is_dir {
                self.collect(&entry.children)
            } else if fbx(&entry.path) || extension(&entry.path, "rvemat") {
                self.paths.insert(entry.path.clone());
            } else if extension(&entry.path, "png") {
                self.pngs.push(entry.path.clone());
            }
        }
    }
}

struct Run {
    cancel: Arc<AtomicBool>,
    events: flume::Receiver<Event>,
}

impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}

#[derive(Default)]
pub struct Progress {
    pub file: String,
    pub done: usize,
    pub total: usize,
    pub rendering: bool,
}

type Decoded = (String, String, Result<TextureData, String>);
struct Reader {
    request: flume::Sender<(String, Entry)>,
    results: flume::Receiver<Decoded>,
}

impl Reader {
    fn start(root: PathBuf) -> std::io::Result<Self> {
        let (request, rx) = flume::bounded::<(String, Entry)>(8);
        let (tx, results) = flume::bounded(8);
        std::thread::Builder::new()
            .name("rve-card-reader".into())
            .spawn(move || {
                for (path, entry) in rx {
                    let data = cache::load(&root, &path, &entry);
                    if tx.send((path, entry.image, data)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self { request, results })
    }
}

#[derive(Default)]
pub struct ProjectPreviews {
    root: PathBuf,
    inventory: Inventory,
    ready: Index,
    unpublished: Arc<Mutex<Index>>,
    textures: HashMap<String, (u64, egui::TextureHandle)>,
    // Reuse the peak grid allocation. Dropping a handle frees its GPU image,
    // but the renderer never recycles the corresponding UI table slot.
    spare: Vec<egui::TextureHandle>,
    clock: u64,
    reader: Option<Reader>,
    reading: HashSet<String>,
    visible: Arc<Mutex<Vec<String>>>,
    frame_visible: Vec<String>,
    worker: Option<JoinHandle<()>>,
    run: Option<Run>,
    restart: bool,
    modal: bool,
    pub progress: Progress,
}

impl ProjectPreviews {
    pub fn reset(&mut self) {
        self.clear();
        *self = Self {
            spare: std::mem::take(&mut self.spare),
            ..Default::default()
        };
    }

    pub fn open(&mut self, root: &Path, tree: &[AssetEntry]) {
        self.reset();
        self.root = root.to_owned();
        self.inventory.collect(tree);
        self.restart = true; // Also prune the last entry when Assets became empty while closed.
        self.modal = !self.inventory.paths.is_empty();
    }

    pub fn tree_changed(&mut self, root: &Path, tree: &[AssetEntry]) {
        if self.root != root {
            self.open(root, tree);
            return;
        }
        let mut inventory = Inventory::default();
        inventory.collect(tree);
        if inventory == self.inventory {
            return;
        }
        let png_changed = inventory.pngs != self.inventory.pngs;
        self.inventory = inventory;
        self.invalidate(|path, _| png_changed && fbx(path));
    }

    pub fn changed(&mut self, changes: &AssetChanges) {
        let relevant = changes.rescan
            || !changes.directory_paths.is_empty()
            || changes.paths.iter().any(|p| {
                let path = p.as_str();
                ["png", "fbx", "rvemat", "rveshader"]
                    .iter()
                    .any(|ext| extension(path, ext))
                    || path.to_ascii_lowercase().ends_with(".fbx.lod.toml")
            });
        if !relevant {
            return;
        }
        self.invalidate(|path, entry| {
            changes.rescan
                || changes
                    .paths
                    .iter()
                    .chain(&changes.directory_paths)
                    .any(|p| {
                        let changed = p.as_str();
                        let matches = |key: &str| {
                            key.eq_ignore_ascii_case(changed)
                                || key
                                    .strip_prefix(changed)
                                    .is_some_and(|s| s.starts_with('/'))
                        };
                        matches(path)
                            || entry.dependencies.keys().any(|k| matches(k))
                            || (fbx(path)
                                && changed
                                    .strip_suffix(".lod.toml")
                                    .is_some_and(|s| s.eq_ignore_ascii_case(path)))
                    })
        });
    }

    pub fn saved(&mut self, path: &str) {
        self.invalidate(|key, _| key == path)
    }

    fn invalidate(&mut self, affected: impl Fn(&str, &Entry) -> bool) {
        if self.root.as_os_str().is_empty() {
            return;
        }
        self.ready
            .retain(|path, e| self.inventory.paths.contains(path) && !affected(path, e));
        self.spare.extend(
            self.textures
                .extract_if(|path, _| !self.ready.contains_key(path))
                .map(|(_, (_, handle))| handle),
        );
        self.run = None;
        self.restart = true;
    }

    // Keep completed cards, but retry an interrupted GPU request on restore.
    pub fn suspend_capture(&mut self) {
        if self.run.take().is_some() {
            self.restart = true;
        }
    }

    pub fn clear(&mut self) {
        self.run = None;
        self.reader = None;
        self.reading.clear();
        self.ready.clear();
        self.unpublished = Default::default();
        self.spare
            .extend(self.textures.drain().map(|(_, (_, handle))| handle));
        self.restart = false;
        self.modal = false;
    }

    pub fn pending(&self) -> bool {
        self.run.is_some() || self.restart || !self.reading.is_empty()
    }
    pub fn modal_open(&self) -> bool {
        self.modal
    }
    pub fn background(&mut self) {
        self.modal = false;
    }

    pub fn get(&mut self, path: &str) -> Option<egui::TextureId> {
        if !self.inventory.paths.contains(path) {
            return None;
        }
        self.frame_visible.push(path.to_owned());
        let entry = self.ready.get(path)?;
        self.clock += 1;
        if let Some((last, handle)) = self.textures.get_mut(path) {
            *last = self.clock;
            return Some(handle.id());
        }
        if entry.image.is_empty() {
            // No disk copy survived eviction. Coalesce visible misses only after
            // the current pass finishes so scrolling cannot cancel its capture.
            if self.run.is_none() {
                self.ready.remove(path);
                self.restart = true;
            }
            return None;
        }
        if !self.reading.contains(&entry.image)
            && let Some(reader) = &self.reader
            && reader
                .request
                .try_send((path.to_owned(), entry.clone()))
                .is_ok()
        {
            self.reading.insert(entry.image.clone());
        }
        None
    }

    // Only called by poll, before the UI requests any texture IDs for this frame.
    fn insert(&mut self, ctx: &egui::Context, path: String, rgba: &[u8], limit: usize) {
        self.clock += 1;
        let image = egui::ColorImage::from_rgba_unmultiplied([MAX_PREVIEW_SIDE as usize; 2], rgba);
        if let Some((_, old)) = self.textures.remove(&path) {
            self.spare.push(old);
        }
        self.trim(limit - 1);
        let handle = if let Some(mut handle) = self.spare.pop() {
            handle.set_partial([0, 0], image, egui::TextureOptions::LINEAR);
            handle
        } else {
            ctx.load_texture("Project preview", image, egui::TextureOptions::LINEAR)
        };
        self.textures.insert(path, (self.clock, handle));
    }

    // A grid wider than the normal LRU must not evict its own visible rows every frame.
    fn trim(&mut self, limit: usize) {
        while self.textures.len() > limit
            && let Some(old) = self
                .textures
                .iter()
                .min_by_key(|(_, v)| v.0)
                .map(|(p, _)| p.clone())
        {
            self.spare.push(self.textures.remove(&old).unwrap().1);
        }
    }

    fn start(&mut self, log: &mut ConsoleLog) {
        self.restart = false;
        let (events, rx) = flume::bounded(32);
        let cancel = Arc::new(AtomicBool::new(false));
        let pass = Pass {
            root: self.root.clone(),
            retained: self.ready.clone(),
            unpublished: self.unpublished.clone(),
            pending: self
                .inventory
                .paths
                .iter()
                .filter(|p| !self.ready.contains_key(*p))
                .cloned()
                .collect(),
            pngs: self.inventory.pngs.clone(),
            visible: self.visible.clone(),
            cancel: cancel.clone(),
            events,
        };
        self.progress = Progress {
            total: pass.pending.len(),
            ..Default::default()
        };
        if self.reader.is_none() && !pass.pending.is_empty() {
            match Reader::start(self.root.clone()) {
                Ok(reader) => self.reader = Some(reader),
                Err(error) => log.error(error.to_string()),
            }
        }
        match std::thread::Builder::new()
            .name("rve-project-previews".into())
            .spawn(move || pass.run())
        {
            Ok(handle) => {
                self.worker = Some(handle);
                self.run = Some(Run { cancel, events: rx });
            }
            Err(error) => {
                log.error(error.to_string());
                self.modal = false;
            }
        }
    }

    pub fn poll(&mut self, ctx: &egui::Context, log: &mut ConsoleLog) -> Option<RenderRequest> {
        let limit = MAX_PREVIEWS.max(self.frame_visible.len());
        self.trim(limit);
        if let Ok(mut visible) = self.visible.try_lock() {
            std::mem::swap(&mut *visible, &mut self.frame_visible);
        }
        self.frame_visible.clear();
        while let Some((path, key, result)) =
            self.reader.as_ref().and_then(|r| r.results.try_recv().ok())
        {
            self.reading.remove(&key);
            if self.ready.get(&path).is_none_or(|entry| entry.image != key) {
                continue;
            }
            match result {
                Ok(image) => self.insert(ctx, path, &image.rgba, limit),
                Err(error) => {
                    log.error(format!("{path}: {error}"));
                    self.saved(&path);
                }
            }
        }
        if self.restart && self.worker.as_ref().is_none_or(JoinHandle::is_finished) {
            self.start(log);
        }
        for _ in 0..64 {
            let event = self.run.as_ref()?.events.try_recv();
            match event {
                Ok(Event::Checking(file, done, total)) => {
                    self.progress = Progress {
                        file,
                        done,
                        total,
                        rendering: false,
                    }
                }
                Ok(Event::Render(request)) => {
                    self.progress.rendering = true;
                    return Some(request);
                }
                Ok(Event::Ready(path, mut entry, fallback)) => {
                    if let Some(image) = fallback {
                        // The image exists only in the LRU. Do not repeatedly read a failed disk.
                        entry.image.clear();
                        self.insert(ctx, path.clone(), &image.rgba8, limit);
                    }
                    self.ready.insert(path, entry);
                }
                Ok(Event::Error(message)) => log.error(format!("Project preview: {message}")),
                Err(flume::TryRecvError::Empty) => break,
                Ok(Event::Done) | Err(flume::TryRecvError::Disconnected) => {
                    if event.is_err() {
                        log.error("Project preview worker stopped".to_owned());
                    }
                    self.progress.done = self.progress.total;
                    self.run = None;
                    self.modal = false;
                    break;
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests;
