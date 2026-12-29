//! Revisions of bytes consumed by preparation. Keep only fingerprints, not a
//! second copy of the project. Compare the archive's resolved blobs before publish.

use super::{
    BuildError, ResourceHandle, VirtualPath, asset_file_error, require_asset_file, resource_error,
};
use engine_assets::{ModelSource, TextureData};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Revision {
    pub len: u64,
    pub hash: [u8; 32],
}

impl Revision {
    pub fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len() as u64,
            hash: *blake3::hash(bytes).as_bytes(),
        }
    }

    pub fn check(self, path: &VirtualPath, actual: Self) -> Result<(), BuildError> {
        if self == actual {
            return Ok(());
        }
        Err(BuildError::input(format!(
            "ресурс /{path} изменился во время сборки, повторите сборку"
        )))
    }

    pub fn file(path: &Path) -> io::Result<Self> {
        let mut input = File::open(path)?;
        let mut digest = blake3::Hasher::new();
        let mut len = 0;
        let mut buffer = [0; 65536];
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
            len += n as u64;
        }
        Ok(Self {
            len,
            hash: *digest.finalize().as_bytes(),
        })
    }
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Snapshot {
    packed: BTreeMap<VirtualPath, Revision>,
    /// Sources replaced by RVEMODEL, including external buffers and settings.
    originals: BTreeMap<VirtualPath, Revision>,
    journals: BTreeSet<VirtualPath>,
    pub regions: BTreeSet<VirtualPath>,
}

impl Snapshot {
    pub fn record(&mut self, path: &VirtualPath, revision: Revision) -> Result<(), BuildError> {
        self.packed
            .entry(path.clone())
            .or_insert(revision)
            .check(path, revision)
    }

    pub fn contains(&self, path: &VirtualPath) -> bool {
        self.packed.contains_key(path)
    }

    pub fn revision(&self, path: &VirtualPath) -> Result<Revision, BuildError> {
        self.packed
            .get(path)
            .copied()
            .ok_or_else(|| BuildError::input(format!("ресурс /{path} отсутствует в снимке")))
    }

    pub fn check(&self, path: &VirtualPath, actual: Revision) -> Result<(), BuildError> {
        self.revision(path)?.check(path, actual)
    }

    /// The header, pixels and archive entry must refer to the same encoded PNG.
    pub fn terrain_png(
        &mut self,
        handle: &ResourceHandle,
        path: &VirtualPath,
    ) -> Result<Vec<u8>, BuildError> {
        let bytes = handle
            .read_all(format!("/{path}"))
            .and_then(|request| request.wait())
            .map_err(|e| resource_error(&format!("PNG /{path}"), e))?;
        self.record(path, Revision::of(&bytes))?;
        Ok(bytes)
    }

    pub fn terrain_texture(
        &mut self,
        handle: &ResourceHandle,
        path: &VirtualPath,
    ) -> Result<TextureData, BuildError> {
        engine_assets::decode_png(&self.terrain_png(handle, path)?)
            .map_err(|e| BuildError::input(format!("PNG /{path}: {e}")))
    }

    pub fn model(&mut self, source: &ModelSource) -> Result<(), BuildError> {
        for (name, bytes) in std::iter::once((source.path(), source.bytes())).chain(source.files())
        {
            let path = VirtualPath::parse(name)
                .map_err(|e| BuildError::input(format!("модель {name}: {e}")))?;
            let revision = Revision::of(bytes);
            self.originals
                .entry(path.clone())
                .or_insert(revision)
                .check(&path, revision)?;
        }
        Ok(())
    }

    pub fn watch_journal(&mut self, root: &Path, journal: VirtualPath) -> Result<(), BuildError> {
        check_journal(root, &journal)?;
        self.journals.insert(journal);
        Ok(())
    }

    pub fn check_journals(&self, root: &Path) -> Result<(), BuildError> {
        for journal in &self.journals {
            check_journal(root, journal)?;
        }
        Ok(())
    }

    pub fn verify(&self, root: &Path, report: &engine_pak::BuildReport) -> Result<(), BuildError> {
        let mut matched = 0;
        for asset in &report.assets {
            // Aliases and external owners carry the physical blob's hash.
            let actual = Revision {
                len: asset.size,
                hash: *asset.content_hash.as_bytes(),
            };
            if let Some(expected) = self.packed.get(&asset.path) {
                expected.check(&asset.path, actual)?;
                matched += 1;
            } else if let Some(expected) = self.originals.get(&asset.path) {
                expected.check(&asset.path, actual)?;
            }
        }
        if matched != self.packed.len() {
            let paths: BTreeSet<_> = report.assets.iter().map(|a| &a.path).collect();
            let missing = self
                .packed
                .keys()
                .find(|k| !paths.contains(*k))
                .expect("unique catalog paths");
            return Err(BuildError::input(format!(
                "в архиве отсутствует ресурс /{missing}"
            )));
        }
        for (path, expected) in &self.originals {
            let file = require_asset_file(root, path)?;
            let actual = Revision::file(&file).map_err(|e| asset_file_error(path, &file, e))?;
            expected.check(path, actual)?;
        }
        self.check_journals(root)
    }
}

fn check_journal(root: &Path, path: &VirtualPath) -> Result<(), BuildError> {
    let file = root.join(path.as_str());
    match fs::symlink_metadata(&file) {
        Ok(_) => Err(BuildError::input(format!(
            "журнал /{path}: незавершённое сохранение тирейна, откройте проект в редакторе"
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(asset_file_error(path, &file, error)),
    }
}
