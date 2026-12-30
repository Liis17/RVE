//! Кеши проекта в `<проект>/.rve` для вкладки Cache в Preferences: размер и очистка.
//!
//! Превью и артефакты сборки можно пересоздать. Обход и удаление
//! больших каталогов (`target` бывает в гигабайтах) идут в фоновом потоке.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Кеш проекта: каталог внутри `.rve` и назначение для подписи.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectCache {
    pub dir: &'static str,
    pub label: &'static str,
}

pub const PREVIEW_DIR: &str = "preview-cache";
/// Serializes publication with Preferences deletion, only ever locked on worker threads.
pub static PREVIEW_IO: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub const PROJECT_CACHES: [ProjectCache; 6] = [
    ProjectCache {
        dir: "target",
        label: "Rust scripts build (cargo target)",
    },
    ProjectCache {
        dir: "cargo-home",
        label: "Downloaded cargo dependencies",
    },
    ProjectCache {
        dir: "pak-cache",
        label: "Compressed blocks of game builds",
    },
    ProjectCache {
        dir: "model-cache",
        label: "Packed models of game builds",
    },
    ProjectCache {
        dir: "audio-cache",
        label: "Prepared audio of game builds",
    },
    ProjectCache {
        dir: PREVIEW_DIR,
        label: "Project model and material previews",
    },
];

/// Каталог кеша `cache` проекта `root`.
pub fn cache_path(root: &Path, cache: &ProjectCache) -> PathBuf {
    root.join(".rve").join(cache.dir)
}

/// Logical sizes; skip links, including Windows junctions and mount points.
pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[cfg(unix)]
fn device(meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev()
}
// Nested Windows volume mount points are reparse points and never traversed.
#[cfg(windows)]
fn device(_: &std::fs::Metadata) -> u64 {
    0
}

fn logical_size(path: &Path, volume: u64, skipped: &[PathBuf], partial: &mut bool) -> u64 {
    let mut pending = vec![path.to_owned()];
    let mut total = 0_u64;
    while let Some(path) = pending.pop() {
        if skipped.contains(&path) {
            continue;
        }
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) => {
                *partial |= error.kind() != std::io::ErrorKind::NotFound;
                continue;
            }
        };
        if is_link(&meta) || device(&meta) != volume {
            continue;
        }
        if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
        if meta.is_dir() {
            match std::fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        match entry {
                            Ok(entry) => pending.push(entry.path()),
                            Err(_) => *partial = true,
                        }
                    }
                }
                Err(_) => *partial = true,
            }
        }
    }
    total
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct VolumeReport {
    pub total: u64,
    pub free: u64,
    pub project_without_cache: u64,
    pub cache_on_volume: u64,
    pub partial: bool,
}

impl VolumeReport {
    /// Project sizes are logical; allocate them from the used part of the physical volume.
    /// Clamping handles sparse/compressed/reflinked files and concurrent changes.
    pub fn segments(&self) -> [u64; 4] {
        let free = self.free.min(self.total);
        let used = self.total - free;
        let project = self.project_without_cache.min(used);
        let cache = self.cache_on_volume.min(used - project);
        [project, cache, used - project - cache, free]
    }
}

#[cfg(windows)]
pub(crate) fn volume_space(path: &Path) -> Option<(u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let name = path
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let (mut total, mut free) = (0, 0);
    // SAFETY: name is NUL-terminated and outputs are valid for one u64 each.
    let ok =
        unsafe { GetDiskFreeSpaceExW(name.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    (ok != 0 && total > 0).then_some((total, free))
}

#[cfg(unix)]
pub(crate) fn volume_space(path: &Path) -> Option<(u64, u64)> {
    use std::{ffi::CString, mem::MaybeUninit, os::unix::ffi::OsStrExt};
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: path is NUL-terminated and statvfs initializes the structure on success.
    (unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } == 0).then_some(())?;
    let stat = unsafe { stat.assume_init() };
    let bytes =
        |blocks| u64::try_from(u128::from(blocks) * u128::from(stat.f_frsize)).unwrap_or(u64::MAX);
    let total = bytes(stat.f_blocks);
    (total > 0).then_some((total, bytes(stat.f_bavail)))
}

fn measure(root: &Path) -> (Vec<u64>, Option<VolumeReport>) {
    let Ok(root) = root.canonicalize() else {
        return (vec![0; PROJECT_CACHES.len()], None);
    };
    let Ok(root_meta) = std::fs::metadata(&root) else {
        return (vec![0; PROJECT_CACHES.len()], None);
    };
    let volume = device(&root_meta);
    let cache_paths = PROJECT_CACHES
        .iter()
        .map(|cache| cache_path(&root, cache))
        .collect::<Vec<_>>();
    let mut partial = false;
    let project_without_cache = logical_size(&root, volume, &cache_paths, &mut partial);
    let mut cache_on_volume = 0_u64;
    let cache_is_link =
        std::fs::symlink_metadata(root.join(".rve")).is_ok_and(|meta| is_link(&meta));
    let sizes = cache_paths
        .iter()
        .map(|path| {
            if cache_is_link {
                return 0;
            }
            let Ok(meta) = std::fs::symlink_metadata(path) else {
                return 0;
            };
            let cache_device = device(&meta);
            let size = logical_size(path, cache_device, &[], &mut partial);
            if cache_device == volume {
                cache_on_volume = cache_on_volume.saturating_add(size);
            }
            size
        })
        .collect();
    let report = volume_space(&root).map(|(total, free)| VolumeReport {
        total,
        free,
        project_without_cache,
        cache_on_volume,
        partial,
    });
    (sizes, report)
}

/// Удаляет каталог кеша; отсутствующий каталог — не ошибка.
pub fn clear(path: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Размеры кешей в порядке [`PROJECT_CACHES`] и ошибка очистки, если была.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CacheReport {
    pub sizes: Vec<u64>,
    pub volume: Option<VolumeReport>,
    pub error: Option<String>,
}

/// Фоновый подсчёт размеров, при необходимости после очистки одного или всех кешей.
pub struct CacheJob {
    clearing_previews: Option<std::thread::JoinHandle<()>>,
    receiver: Receiver<CacheReport>,
    pub root: PathBuf,
}

impl CacheJob {
    /// `clear` — индексы кешей в [`PROJECT_CACHES`], которые нужно удалить до подсчёта.
    pub fn start(root: PathBuf, clear: Vec<usize>) -> Self {
        let (sender, receiver) = mpsc::channel();
        let job_root = root.clone();
        let includes_previews = clear.iter().any(|&i| {
            PROJECT_CACHES
                .get(i)
                .is_some_and(|cache| cache.dir == PREVIEW_DIR)
        });
        let worker = std::thread::spawn(move || {
            let errors = clear
                .into_iter()
                .filter_map(|index| PROJECT_CACHES.get(index))
                .filter_map(|cache| {
                    let _guard = (cache.dir == PREVIEW_DIR)
                        .then(|| PREVIEW_IO.lock().unwrap_or_else(|e| e.into_inner()));
                    let path = cache_path(&root, cache);
                    let linked = [root.join(".rve"), path.clone()].iter().any(|path| {
                        std::fs::symlink_metadata(path).is_ok_and(|meta| is_link(&meta))
                    });
                    if linked {
                        return Some(format!("{}: linked cache is not cleared", path.display()));
                    }
                    self::clear(&path).err()
                })
                .collect::<Vec<_>>();
            let (sizes, volume) = measure(&root);
            let _ = sender.send(CacheReport {
                sizes,
                volume,
                error: (!errors.is_empty()).then(|| errors.join("\n")),
            });
        });
        Self {
            clearing_previews: includes_previews.then_some(worker),
            receiver,
            root: job_root,
        }
    }

    pub fn clearing_previews(&self, root: &Path) -> bool {
        self.root == root
            && self
                .clearing_previews
                .as_ref()
                .is_some_and(|job| !job.is_finished())
    }

    /// Готовый отчёт; `None`, пока поток работает.
    pub fn poll(&self) -> Option<CacheReport> {
        match self.receiver.try_recv() {
            Ok(report) => Some(report),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(CacheReport {
                sizes: Vec::new(),
                volume: None,
                error: Some("подсчёт кеша прерван".to_owned()),
            }),
        }
    }

    /// Ждёт отчёт; только для тестов.
    #[cfg(test)]
    pub fn wait(self) -> CacheReport {
        self.receiver.recv().unwrap()
    }
}

/// Размер в байтах для подписи: B, KB, MB или GB.
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_reports_sizes_and_clears_only_the_requested_cache() {
        let root = std::env::temp_dir().join(format!("rve-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let target = root.join(".rve/target/debug");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("a.dll"), vec![0; 1000]).unwrap();
        std::fs::write(target.join("b.pdb"), vec![0; 24]).unwrap();
        std::fs::create_dir_all(root.join(".rve/pak-cache")).unwrap();
        std::fs::write(root.join(".rve/pak-cache/x"), vec![0; 7]).unwrap();
        std::fs::create_dir_all(root.join(".rve/audio-cache")).unwrap();
        std::fs::write(root.join(".rve/audio-cache/x"), vec![0; 5]).unwrap();
        std::fs::create_dir_all(root.join(".rve/editor")).unwrap();
        std::fs::write(root.join(".rve/editor/autosave"), "keep").unwrap();

        std::fs::create_dir_all(root.join(".rve/preview-cache")).unwrap();
        std::fs::write(root.join(".rve/preview-cache/index.json"), "{}").unwrap();
        let report = CacheJob::start(root.clone(), Vec::new()).wait();
        assert_eq!(report.sizes, [1024, 0, 7, 0, 5, 2]);
        if let Some(volume) = report.volume {
            assert_eq!(volume.project_without_cache, 4);
            assert_eq!(volume.cache_on_volume, 1038);
            assert_eq!(volume.segments().iter().sum::<u64>(), volume.total);
        }
        assert_eq!(report.error, None);

        let report = CacheJob::start(root.clone(), vec![0]).wait();
        assert_eq!(report.sizes, [0, 0, 7, 0, 5, 2]);
        assert!(!root.join(".rve/target").exists());
        assert!(root.join(".rve/editor/autosave").is_file());
        let report = CacheJob::start(root.clone(), vec![4]).wait();
        assert_eq!(report.sizes, [0, 0, 7, 0, 0, 2]);
        assert!(!root.join(".rve/audio-cache").exists());
        let report = CacheJob::start(root.clone(), vec![5]).wait();
        assert_eq!(report.sizes, [0, 0, 7, 0, 0, 0]);
        assert!(!root.join(".rve/preview-cache").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sizes_are_formatted_with_binary_units() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(1536), "1.5 KB");
        assert_eq!(format_size(56 * 1024 * 1024), "56.0 MB");
        assert_eq!(format_size(3 * 1024 * 1024 * 1024), "3.0 GB");
    }
}
