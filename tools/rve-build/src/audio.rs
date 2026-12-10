use crate::error::BuildError;
use crate::models::ModelPreparationMode;
use crate::temporary::TempDir;
use engine_audio::prepared::{
    MAX_PREPARED_AUDIO_BYTES, PREPARED_AUDIO_VERSION, encode, is_prepared_audio,
};
use engine_files::VirtualPath;
use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const CACHE_MAGIC: &[u8; 8] = b"RVEACACH";
const CACHE_SCHEMA_VERSION: u32 = 1;
const CACHE_HEADER_BYTES: usize = 8 + 4 + 32 + 8 + 32;
const CACHE_KEY_CONTEXT: &str = "RVE rve-build prepared audio cache key v1";
const ENCODER_REVISION: &str = "engine-audio prepared encoder";
const MAX_CACHE_RECORD_BYTES: u64 = (MAX_PREPARED_AUDIO_BYTES + CACHE_HEADER_BYTES) as u64;

static NEXT_TEMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CacheOutcome {
    Hit,
    Miss,
    Rejected,
}

enum CacheRead {
    Hit(Vec<u8>),
    Miss,
    Rejected,
}

pub(crate) struct AudioPreparer {
    mode: ModelPreparationMode,
    cache: Option<AudioCache>,
    temp_dir: Option<TempDir>,
    files: BTreeMap<VirtualPath, PathBuf>,
}

impl AudioPreparer {
    pub(crate) fn new(project_dir: &Path, mode: ModelPreparationMode) -> Self {
        let cache = match mode {
            ModelPreparationMode::Direct => None,
            ModelPreparationMode::ReadOnly => {
                Some(AudioCache::new(audio_cache_dir(project_dir), false))
            }
            ModelPreparationMode::Build => {
                Some(AudioCache::new(audio_cache_dir(project_dir), true))
            }
        };
        Self {
            mode,
            cache,
            temp_dir: None,
            files: BTreeMap::new(),
        }
    }

    pub(crate) fn converts_audio(&self) -> bool {
        self.mode != ModelPreparationMode::Direct
    }

    pub(crate) fn prepare(
        &mut self,
        path: &VirtualPath,
        source: &[u8],
    ) -> Result<Vec<u8>, BuildError> {
        let asset_path = format!("/{path}");
        let extension = Path::new(path.as_str())
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default();
        let prepared = match &mut self.cache {
            Some(cache) => cache.prepare(&asset_path, extension, source)?.0,
            None => convert(&asset_path, extension, source)?,
        };

        if self.mode == ModelPreparationMode::Build {
            let temp_dir = match self.temp_dir.as_mut() {
                Some(temp_dir) => temp_dir,
                None => {
                    self.temp_dir =
                        Some(TempDir::create(&std::env::temp_dir(), "rve-build-audio")?);
                    self.temp_dir.as_mut().expect("created above")
                }
            };
            let staged = temp_dir.path().join(path.as_str().trim_start_matches('/'));
            if let Some(parent) = staged.parent() {
                fs::create_dir_all(parent).map_err(|error| {
                    BuildError::operational(format!(
                        "не удалось подготовить временный аудиофайл {asset_path}: {error}"
                    ))
                })?;
            }
            fs::write(&staged, &prepared).map_err(|error| {
                BuildError::operational(format!(
                    "не удалось записать временный аудиофайл {asset_path}: {error}"
                ))
            })?;
            self.files.insert(path.clone(), staged);
        }
        Ok(prepared)
    }

    pub(crate) fn file_for(&self, path: &VirtualPath) -> Option<&Path> {
        self.files.get(path).map(PathBuf::as_path)
    }

    pub(crate) fn into_temp_dir(self) -> Option<std::sync::Arc<TempDir>> {
        self.temp_dir.map(std::sync::Arc::new)
    }
}

pub(crate) fn audio_cache_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".rve").join("audio-cache")
}

struct AudioCache {
    root: PathBuf,
    writable: bool,
    write_disabled: bool,
    warned_unavailable: bool,
}

impl AudioCache {
    fn new(root: PathBuf, writable: bool) -> Self {
        Self {
            root,
            writable,
            write_disabled: false,
            warned_unavailable: false,
        }
    }

    fn prepare(
        &mut self,
        asset_path: &str,
        extension: &str,
        source: &[u8],
    ) -> Result<(Vec<u8>, CacheOutcome), BuildError> {
        let key = cache_key(asset_path, source);
        let path = self.entry_path(&key);
        let outcome = match self.read_entry(&path, &key) {
            CacheRead::Hit(prepared) => return Ok((prepared, CacheOutcome::Hit)),
            CacheRead::Miss => CacheOutcome::Miss,
            CacheRead::Rejected => CacheOutcome::Rejected,
        };
        let prepared = convert(asset_path, extension, source)?;
        if self.writable
            && !self.write_disabled
            && let Err(error) = self.write_entry(&path, &key, &prepared)
        {
            self.warn_unavailable(&error);
            self.write_disabled = true;
        }
        Ok((prepared, outcome))
    }

    fn read_entry(&mut self, path: &Path, key: &[u8; 32]) -> CacheRead {
        let record = match read_cache_record(path) {
            Ok(record) => record,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return CacheRead::Miss,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => {
                return CacheRead::Rejected;
            }
            Err(error) => {
                self.warn_unavailable(&error);
                return CacheRead::Miss;
            }
        };
        let Some(prepared) = decode_cache_record(record, key) else {
            return CacheRead::Rejected;
        };
        if !is_prepared_audio(&prepared) {
            return CacheRead::Rejected;
        }
        CacheRead::Hit(prepared)
    }

    fn write_entry(&mut self, path: &Path, key: &[u8; 32], payload: &[u8]) -> io::Result<()> {
        if payload.len() > MAX_PREPARED_AUDIO_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "готовый аудиофайл превышает предел 256 MiB",
            ));
        }
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("путь кеша без родительского каталога"))?;
        fs::create_dir_all(parent)?;
        let temp = parent.join(format!(
            ".{}.tmp-{}-{}",
            path.file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("audio"),
            std::process::id(),
            NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
        ));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            file.write_all(CACHE_MAGIC)?;
            file.write_all(&CACHE_SCHEMA_VERSION.to_le_bytes())?;
            file.write_all(key)?;
            file.write_all(&(payload.len() as u64).to_le_bytes())?;
            file.write_all(blake3::hash(payload).as_bytes())?;
            file.write_all(payload)?;
            file.sync_all()?;
            if path.exists() {
                fs::remove_file(path)?;
            }
            fs::rename(&temp, path)
        })();
        if result.is_err() {
            let _ = fs::remove_file(temp);
        }
        result
    }

    fn entry_path(&self, key: &[u8; 32]) -> PathBuf {
        let hex = blake3::Hash::from_bytes(*key).to_hex().to_string();
        self.root.join(&hex[..2]).join(format!("{hex}.rveaudio"))
    }

    fn warn_unavailable(&mut self, error: &io::Error) {
        if !self.warned_unavailable {
            eprintln!(
                "предупреждение: кеш готового звука {} недоступен, преобразование выполняется без него: {error}",
                self.root.display()
            );
            self.warned_unavailable = true;
        }
    }
}

fn convert(asset_path: &str, extension: &str, source: &[u8]) -> Result<Vec<u8>, BuildError> {
    encode(extension, source)
        .map_err(|error| BuildError::input(format!("аудиофайл {asset_path}: {error}")))
}

fn cache_key(asset_path: &str, source: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key(CACHE_KEY_CONTEXT);
    hash_field(&mut hasher, &CACHE_SCHEMA_VERSION.to_le_bytes());
    hash_field(&mut hasher, &PREPARED_AUDIO_VERSION.to_le_bytes());
    hash_field(
        &mut hasher,
        format!("{ENCODER_REVISION}-{}", engine_audio::VERSION).as_bytes(),
    );
    hash_field(&mut hasher, asset_path.as_bytes());
    hash_field(&mut hasher, source);
    *hasher.finalize().as_bytes()
}

fn hash_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn read_cache_record(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let length = file.metadata()?.len();
    if length > MAX_CACHE_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "запись кеша превышает предел 256 MiB",
        ));
    }
    let capacity = usize::try_from(length)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "длина кеша слишком велика"))?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(capacity).map_err(|error| {
        io::Error::other(format!("не удалось выделить память под кеш звука: {error}"))
    })?;
    file.take(MAX_CACHE_RECORD_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CACHE_RECORD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "запись кеша превышает предел 256 MiB",
        ));
    }
    Ok(bytes)
}

fn decode_cache_record(mut record: Vec<u8>, key: &[u8; 32]) -> Option<Vec<u8>> {
    if record.len() < CACHE_HEADER_BYTES || &record[..8] != CACHE_MAGIC {
        return None;
    }
    let schema = u32::from_le_bytes(record[8..12].try_into().ok()?);
    if schema != CACHE_SCHEMA_VERSION || &record[12..44] != key {
        return None;
    }
    let payload_len = u64::from_le_bytes(record[44..52].try_into().ok()?);
    if payload_len > MAX_PREPARED_AUDIO_BYTES as u64
        || payload_len as usize != record.len() - CACHE_HEADER_BYTES
    {
        return None;
    }
    let payload_start = CACHE_HEADER_BYTES;
    let payload = &record[payload_start..];
    if blake3::hash(payload).as_bytes() != &record[52..84] {
        return None;
    }
    record.copy_within(payload_start.., 0);
    record.truncate(payload_len as usize);
    Some(record)
}

#[cfg(test)]
mod tests {
    use super::{
        AudioCache, CACHE_MAGIC, CacheOutcome, audio_cache_dir, cache_key, decode_cache_record,
    };
    use crate::models::ModelPreparationMode;
    use crate::temporary::TempDir;
    use engine_audio::prepared;
    use engine_files::VirtualPath;
    use std::fs;

    fn temp_dir(prefix: &str) -> TempDir {
        TempDir::create(&std::env::temp_dir(), prefix).unwrap()
    }

    fn wav_mono_16(samples: &[i16]) -> Vec<u8> {
        let data_len = (samples.len() * 2) as u32;
        let mut bytes = Vec::with_capacity(44 + data_len as usize);
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&22_050_u32.to_le_bytes());
        bytes.extend_from_slice(&44_100_u32.to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        for sample in samples {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn audio_cache_reuses_and_repairs_corrupt_entries() {
        let root = temp_dir("rve-audio-cache-test");
        let mut cache = AudioCache::new(audio_cache_dir(root.path()), true);
        let source = wav_mono_16(&[0, 8192, -4096, 16384]);
        let (first, miss) = cache.prepare("/audio/test.wav", "wav", &source).unwrap();
        assert_eq!(miss, CacheOutcome::Miss);
        let key = cache_key("/audio/test.wav", &source);
        let entry = cache.entry_path(&key);
        let (second, hit) = cache.prepare("/audio/test.wav", "wav", &source).unwrap();
        assert_eq!(hit, CacheOutcome::Hit);
        assert_eq!(second, first);
        assert_eq!(
            prepared::decode(&second).unwrap().samples,
            [0.0, 0.25, -0.125, 0.5]
        );

        fs::write(&entry, b"corrupt").unwrap();
        let (repaired, rejected) = cache.prepare("/audio/test.wav", "wav", &source).unwrap();
        assert_eq!(rejected, CacheOutcome::Rejected);
        assert_eq!(repaired, first);
        assert!(fs::read(&entry).unwrap().starts_with(CACHE_MAGIC));
    }

    #[test]
    fn audio_cache_key_tracks_schema_version_path_and_source() {
        let source = wav_mono_16(&[0]);
        assert_eq!(
            cache_key("/audio/a.wav", &source),
            cache_key("/audio/a.wav", &source)
        );
        assert_ne!(
            cache_key("/audio/a.wav", &source),
            cache_key("/audio/b.wav", &source)
        );
        assert_ne!(
            cache_key("/audio/a.wav", &source),
            cache_key("/audio/a.wav", b"changed")
        );
    }

    #[test]
    fn audio_preparer_stages_prepared_files_only_for_builds() {
        let root = temp_dir("rve-audio-stage-test");
        let path = VirtualPath::parse("/audio/test.wav").unwrap();
        let source = wav_mono_16(&[0, 8192]);
        let mut build = super::AudioPreparer::new(root.path(), ModelPreparationMode::Build);
        let prepared = build.prepare(&path, &source).unwrap();
        let staged = build.file_for(&path).unwrap();
        assert_eq!(fs::read(staged).unwrap(), prepared);
        assert!(prepared.starts_with(b"RVEAUDIO"));
        drop(build);

        let direct = super::AudioPreparer::new(root.path(), ModelPreparationMode::Direct);
        assert!(!direct.converts_audio());
        assert!(direct.file_for(&path).is_none());
    }

    #[test]
    fn cache_record_rejects_wrong_key_and_bad_payload_hash() {
        let root = temp_dir("rve-audio-cache-record");
        let mut cache = AudioCache::new(audio_cache_dir(root.path()), true);
        let source = wav_mono_16(&[0]);
        cache.prepare("/audio/test.wav", "wav", &source).unwrap();
        let key = cache_key("/audio/test.wav", &source);
        let record = fs::read(cache.entry_path(&key)).unwrap();
        assert!(decode_cache_record(record.clone(), &key).is_some());
        assert!(decode_cache_record(record, &[0; 32]).is_none());

        let mut record = fs::read(cache.entry_path(&key)).unwrap();
        *record.last_mut().unwrap() ^= 1;
        assert!(decode_cache_record(record, &key).is_none());
    }
}
