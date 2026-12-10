//! Кеши проекта в `<проект>/.rve` для вкладки Cache в Preferences: размер и очистка.
//!
//! Все кеши пересоздаются при следующей сборке, поэтому их можно удалять. Обход и удаление
//! больших каталогов (`target` бывает в гигабайтах) идут в фоновом потоке.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// Кеш проекта: каталог внутри `.rve` и назначение для подписи.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProjectCache {
    pub dir: &'static str,
    pub label: &'static str,
}

pub const PROJECT_CACHES: [ProjectCache; 5] = [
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
];

/// Каталог кеша `cache` проекта `root`.
pub fn cache_path(root: &Path, cache: &ProjectCache) -> PathBuf {
    root.join(".rve").join(cache.dir)
}

/// Суммарный размер файлов каталога; символические ссылки не обходятся, отсутствующий — 0.
pub fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_size(&entry.path()),
            Ok(kind) if kind.is_file() => entry.metadata().map_or(0, |meta| meta.len()),
            _ => 0,
        })
        .sum()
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
    pub error: Option<String>,
}

/// Фоновый подсчёт размеров, при необходимости после очистки одного или всех кешей.
pub struct CacheJob {
    receiver: Receiver<CacheReport>,
}

impl CacheJob {
    /// `clear` — индексы кешей в [`PROJECT_CACHES`], которые нужно удалить до подсчёта.
    pub fn start(root: PathBuf, clear: Vec<usize>) -> Self {
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let errors = clear
                .into_iter()
                .filter_map(|index| PROJECT_CACHES.get(index))
                .filter_map(|cache| self::clear(&cache_path(&root, cache)).err())
                .collect::<Vec<_>>();
            let sizes = PROJECT_CACHES
                .iter()
                .map(|cache| dir_size(&cache_path(&root, cache)))
                .collect();
            let _ = sender.send(CacheReport {
                sizes,
                error: (!errors.is_empty()).then(|| errors.join("\n")),
            });
        });
        Self { receiver }
    }

    /// Готовый отчёт; `None`, пока поток работает.
    pub fn poll(&self) -> Option<CacheReport> {
        match self.receiver.try_recv() {
            Ok(report) => Some(report),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(CacheReport {
                sizes: Vec::new(),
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

        let report = CacheJob::start(root.clone(), Vec::new()).wait();
        assert_eq!(report.sizes, [1024, 0, 7, 0, 5]);
        assert_eq!(report.error, None);

        let report = CacheJob::start(root.clone(), vec![0]).wait();
        assert_eq!(report.sizes, [0, 0, 7, 0, 5]);
        assert!(!root.join(".rve/target").exists());
        assert!(root.join(".rve/editor/autosave").is_file());
        let report = CacheJob::start(root.clone(), vec![4]).wait();
        assert_eq!(report.sizes, [0, 0, 7, 0, 0]);
        assert!(!root.join(".rve/audio-cache").exists());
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
