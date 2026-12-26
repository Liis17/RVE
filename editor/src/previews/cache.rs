//! Only the worker touches preview files. Cache paths are reconstructed, never taken from JSON.
use super::MAX_PREVIEW_SIDE as SIDE;
use crate::project_cache::{PREVIEW_DIR, PREVIEW_IO, is_link};
use engine_assets::{TextureData, decode_png};
use engine_render::CapturedImage;
use image::ImageEncoder;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

const VERSION: u32 = 1;
pub(super) type Index = BTreeMap<String, Entry>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Entry {
    version: u32,
    pub source: String,
    pub dependencies: BTreeMap<String, String>,
    // A previously missing, higher priority candidate can change FBX resolution.
    pub png_set: Option<String>,
    pub image: String,
    digest: String,
}

pub(super) fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

impl Entry {
    pub fn new(
        source: String,
        dependencies: BTreeMap<String, String>,
        png_set: Option<String>,
    ) -> Self {
        Self {
            version: VERSION,
            source,
            dependencies,
            png_set,
            image: String::new(),
            digest: String::new(),
        }
    }

    fn filename(&self, path: &str) -> String {
        let key = serde_json::to_vec(&(
            path,
            self.version,
            &self.source,
            &self.dependencies,
            &self.digest,
        ))
        .expect("string keys");
        format!("{}.png", hash(&key))
    }

    pub fn valid(&self, path: &str) -> bool {
        self.version == VERSION && self.image == self.filename(path)
    }

    pub fn encode(&mut self, path: &str, image: &CapturedImage) -> Result<Vec<u8>, String> {
        if image.width != SIDE
            || image.height != SIDE
            || image.rgba8.len() != (SIDE * SIDE * 4) as usize
        {
            return Err("unexpected capture dimensions".into());
        }
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&image.rgba8, SIDE, SIDE, image::ExtendedColorType::Rgba8)
            .map_err(|e| e.to_string())?;
        self.digest = hash(&bytes);
        self.image = self.filename(path);
        Ok(bytes)
    }
}

fn directory(root: &Path, create: bool) -> io::Result<PathBuf> {
    let mut dir = root.to_owned();
    for part in [".rve", PREVIEW_DIR, "images"] {
        dir.push(part);
        if create
            && let Err(e) = fs::create_dir(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        let meta = dir.symlink_metadata()?;
        if is_link(&meta) || !meta.is_dir() {
            return Err(io::Error::other(format!(
                "unsafe cache path {}",
                dir.display()
            )));
        }
    }
    Ok(dir)
}

fn read(file: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let meta = file.symlink_metadata()?;
    if is_link(&meta) || !meta.is_file() || meta.len() > limit {
        return Err(io::Error::other("invalid preview file"));
    }
    let mut bytes = Vec::new();
    File::open(file)?.take(limit).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(super) fn index(root: &Path) -> io::Result<Index> {
    let dir = directory(root, false)?;
    let bytes = read(&dir.parent().unwrap().join("index.json"), 64 << 20)?;
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) fn load(root: &Path, path: &str, entry: &Entry) -> Result<TextureData, String> {
    if !entry.valid(path) {
        return Err("invalid preview key".into());
    }
    let bytes = directory(root, false)
        .and_then(|dir| read(&dir.join(&entry.image), 128 << 10))
        .map_err(|e| e.to_string())?;
    if hash(&bytes) != entry.digest
        || bytes.get(16..24) != Some([SIDE.to_be_bytes(); 2].concat().as_slice())
    {
        return Err("invalid preview".into());
    }
    decode_png(&bytes)
}

fn atomic_write(file: &Path, bytes: &[u8], cancel: &AtomicBool) -> io::Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let tmp = file.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut output = File::create_new(&tmp)?;
    let result = output.write_all(bytes);
    drop(output);
    result
        .and_then(|()| {
            if cancel.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            fs::rename(&tmp, file)
        })
        .inspect_err(|_| {
            let _ = fs::remove_file(tmp);
        })
}

pub(super) fn save_image(
    root: &Path,
    entry: &Entry,
    bytes: &[u8],
    cancel: &AtomicBool,
) -> io::Result<()> {
    let _guard = PREVIEW_IO.lock().unwrap_or_else(|e| e.into_inner());
    if cancel.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    atomic_write(&directory(root, true)?.join(&entry.image), bytes, cancel)
}

pub(super) fn publish(
    root: &Path,
    index: &Index,
    cancel: &AtomicBool,
    prune: bool,
) -> io::Result<()> {
    let bytes = serde_json::to_vec(index)?;
    let _guard = PREVIEW_IO.lock().unwrap_or_else(|e| e.into_inner());
    if cancel.load(Ordering::Acquire) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let dir = directory(root, true)?;
    atomic_write(&dir.parent().unwrap().join("index.json"), &bytes, cancel)?;
    if prune {
        let used: HashSet<_> = index.values().map(|e| e.image.as_str()).collect();
        for item in fs::read_dir(dir)? {
            if cancel.load(Ordering::Acquire) {
                break;
            }
            let item = item?;
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            if !used.contains(name)
                && name.strip_suffix(".png").is_some_and(|key| {
                    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
                })
                && item.file_type()?.is_file()
            {
                fs::remove_file(item.path())?;
            }
        }
    }
    Ok(())
}
