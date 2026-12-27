//! Временные сцены Play в отдельном процессе: имя файла и очистка остатков.
//!
//! Снимок сцены, копии её навигационной сетки и запечённой акустики лежат в `Assets`, пока работает `rve-player`.
//! Если редактор завершился аварийно, файлы остаются в проекте и удаляются при следующем
//! открытии.

use std::path::Path;

/// Имя снимка сцены: процесс-владелец и время создания в наносекундах.
pub fn file_name(pid: u32, nanos: u128) -> String {
    format!("rve-play-{pid}-{nanos}.rvescene")
}

/// Процесс-владелец, если `name` — результат [`file_name`] или запечённый файл рядом с ним.
fn owner(name: &str) -> Option<u32> {
    let stem = name
        .strip_suffix(".rvescene")
        .or_else(|| name.strip_suffix(".rvenav"))
        .or_else(|| name.strip_suffix(".rveacoustics"))?;
    let (pid, nanos) = stem.strip_prefix("rve-play-")?.split_once('-')?;
    let (pid, nanos) = (pid.parse().ok()?, nanos.parse().ok()?);
    (pid != 0 && file_name(pid, nanos).strip_suffix(".rvescene") == Some(stem)).then_some(pid)
}

/// Удаляет из каталога `assets` снимки сцен, владелец которых уже не работает. Подкаталоги не
/// обходятся. Возвращает ошибки; они не мешают удалить остальные файлы.
pub fn remove_stale(assets: &Path) -> Vec<String> {
    remove_stale_with(assets, process_may_run)
}

fn remove_stale_with(assets: &Path, may_run: impl Fn(u32) -> bool) -> Vec<String> {
    let entries = match std::fs::read_dir(assets) {
        Ok(entries) => entries,
        Err(error) => return vec![format!("{}: {error}", assets.display())],
    };
    entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .and_then(owner)
                .is_some_and(|pid| {
                    // Тип записи каталога не следует по ссылкам.
                    entry.file_type().is_ok_and(|kind| kind.is_file()) && !may_run(pid)
                })
        })
        .filter_map(|entry| {
            let path = entry.path();
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Some(format!("{}: {error}", path.display()))
                }
                _ => None,
            }
        })
        .collect()
}

/// `false`, только если ОС подтвердила, что процесса `pid` нет. Номер, занятый другим
/// процессом, и отказ в доступе считаются работающим владельцем.
#[cfg(windows)]
fn process_may_run(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{
        CloseHandle, ERROR_INVALID_PARAMETER, GetLastError, WAIT_OBJECT_0,
    };
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject};
    // SAFETY: дескриптор открыт с правом SYNCHRONIZE, проверяется без ожидания и закрывается здесь.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return GetLastError() != ERROR_INVALID_PARAMETER;
        }
        let exited = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        CloseHandle(handle);
        !exited
    }
}

/// `false`, только если ОС подтвердила, что процесса `pid` нет. Номер, занятый другим
/// процессом, и отказ в доступе считаются работающим владельцем.
#[cfg(unix)]
fn process_may_run(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return true;
    };
    // SAFETY: сигнал 0 только проверяет существование процесса.
    let exists = unsafe { libc::kill(pid, 0) } == 0;
    exists || std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(any(unix, windows)))]
fn process_may_run(_: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TempAssets(PathBuf);

    impl TempAssets {
        fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = std::env::temp_dir().join(format!(
                "rve-play-scenes-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        fn write(&self, name: &str) {
            std::fs::write(self.0.join(name), "scene").unwrap();
        }

        fn names(&self) -> Vec<String> {
            let mut names = std::fs::read_dir(&self.0)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect::<Vec<_>>();
            names.sort();
            names
        }
    }

    impl Drop for TempAssets {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_snapshots_of_finished_editors_are_removed() {
        let assets = TempAssets::new();
        assets.write(&file_name(41, 1_700_000_000_000_000_000));
        assets.write("rve-play-41-1700000000000000000.rvenav");
        assets.write("rve-play-41-1700000000000000000.rveacoustics");
        assets.write(&file_name(42, 5));
        assets.write("rve-play-42-5.rvenav");
        assets.write("rve-play-42-5.rveacoustics");
        assert!(remove_stale_with(&assets.0, |pid| pid == 42).is_empty());
        assert_eq!(
            assets.names(),
            [
                "rve-play-42-5.rveacoustics",
                "rve-play-42-5.rvenav",
                "rve-play-42-5.rvescene"
            ]
        );
    }

    #[test]
    fn similar_user_files_directories_and_nested_files_are_kept() {
        let assets = TempAssets::new();
        for name in [
            "main.rvescene",
            "rve-play-.rvescene",
            "rve-play-0-5.rvescene",
            "rve-play-41.rvescene",
            "rve-play-41-.rvescene",
            "rve-play-41-5.rveprefab",
            "rve-play-41-5.rvescene.bak",
            "rve-play-41-5-copy.rvescene",
            "rve-play-041-5.rvescene",
            "rve-play-041-5.rvenav",
            "rve-play-041-5.rveacoustics",
            "rve-play-+41-5.rvescene",
            "rve-play-41-05.rvescene",
            "rve-play-99999999999-5.rvescene",
            "rve-play-level-1.rvescene",
            "my-rve-play-41-5.rvescene",
        ] {
            assets.write(name);
        }
        std::fs::create_dir(assets.0.join("rve-play-41-6.rvescene")).unwrap();
        std::fs::create_dir(assets.0.join("scenes")).unwrap();
        assets.write("scenes/rve-play-41-7.rvescene");
        let before = assets.names();
        assert!(remove_stale_with(&assets.0, |_| false).is_empty());
        assert_eq!(assets.names(), before);
        assert!(assets.0.join("scenes/rve-play-41-7.rvescene").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn links_are_kept() {
        let assets = TempAssets::new();
        assets.write("main.rvescene");
        std::os::unix::fs::symlink(
            assets.0.join("main.rvescene"),
            assets.0.join("rve-play-41-5.rvescene"),
        )
        .unwrap();
        assert!(remove_stale_with(&assets.0, |_| false).is_empty());
        assert_eq!(assets.names(), ["main.rvescene", "rve-play-41-5.rvescene"]);
    }

    /// Файл, открытый без разрешения на удаление, удалить нельзя; остальные удаляются.
    #[cfg(windows)]
    #[test]
    fn failed_removal_is_reported_and_does_not_stop_the_cleanup() {
        use std::os::windows::fs::OpenOptionsExt;
        let assets = TempAssets::new();
        assets.write("rve-play-41-5.rvescene");
        assets.write("rve-play-41-6.rvescene");
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(assets.0.join("rve-play-41-5.rvescene"))
            .unwrap();
        let errors = remove_stale_with(&assets.0, |_| false);
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("rve-play-41-5.rvescene"), "{errors:?}");
        assert_eq!(assets.names(), ["rve-play-41-5.rvescene"]);
        drop(held);
    }

    #[test]
    fn missing_assets_directory_is_reported() {
        let assets = TempAssets::new();
        assert_eq!(remove_stale(&assets.0.join("missing")).len(), 1);
    }

    #[test]
    fn running_and_finished_processes_are_told_apart() {
        assert!(process_may_run(std::process::id()));
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--list")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        // На Windows `child` ещё держит дескриптор, поэтому номер не достанется другому процессу.
        assert!(!process_may_run(pid));
    }
}
