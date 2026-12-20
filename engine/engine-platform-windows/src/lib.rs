//! Платформенная интеграция Vulkan и оконной поверхности для Windows.
#![cfg(target_os = "windows")]

use ash::{Entry, LoadingError, vk};
use std::{
    ffi::{CStr, OsString},
    path::{Path, PathBuf},
};

mod instance;
mod video;

pub use instance::{
    Acquire, ActivationError, InstanceLock, PlatformError, activate_running_instance,
};

pub use video::{VideoAudio, VideoFrame, VideoReader, decode_video_audio};

pub use ash_window::{create_surface, enumerate_required_extensions};

/// Platform adapter version.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Дополнительные к surface расширения instance, необходимые платформе.
pub const INSTANCE_EXTENSIONS: &[&CStr] = &[];
/// Флаги создания Vulkan instance для платформы.
pub const INSTANCE_FLAGS: vk::InstanceCreateFlags = vk::InstanceCreateFlags::empty();
/// Дополнительные к swapchain расширения устройства, необходимые платформе.
pub const DEVICE_EXTENSIONS: &[&CStr] = &[];

/// Returns the user's local application cache directory.
pub fn user_cache_dir() -> Option<PathBuf> {
    user_cache_dir_with(|name| std::env::var_os(name))
}

/// Returns the user's roaming application-data directory.
pub fn user_data_dir() -> Option<PathBuf> {
    user_data_dir_with(|name| std::env::var_os(name))
}

fn user_data_dir_with(mut get: impl FnMut(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("APPDATA")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            get("USERPROFILE")
                .filter(|path| !path.is_empty())
                .map(|profile| PathBuf::from(profile).join("AppData").join("Roaming"))
        })
}

/// Makes the process ignore Ctrl+C from its console, so the engine is not closed by it. Child
/// processes inherit the setting; Ctrl+Break and closing the console still terminate.
pub fn ignore_console_interrupt() -> std::io::Result<()> {
    use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;
    // SAFETY: a null handler with TRUE only toggles the process-wide Ctrl+C ignore flag.
    if unsafe { SetConsoleCtrlHandler(None, 1) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Atomically replaces a file using the Windows replace-existing operation.
pub fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    let from: Vec<u16> = from.as_os_str().encode_wide().chain(Some(0)).collect();
    let to: Vec<u16> = to.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: both paths are NUL-terminated UTF-16 buffers valid for this call.
    let result = unsafe {
        MoveFileExW(
            from.as_ptr(),
            to.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn user_cache_dir_with(mut get: impl FnMut(&str) -> Option<OsString>) -> Option<PathBuf> {
    get("LOCALAPPDATA")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            get("USERPROFILE")
                .filter(|path| !path.is_empty())
                .map(|profile| PathBuf::from(profile).join("AppData").join("Local"))
        })
}

/// Показывает системный диалог ошибки. При недоступной GUI-сессии пишет сообщение в stderr.
pub fn show_error_dialog(title: &str, message: &str) {
    use std::{ffi::OsStr, io::Write, os::windows::ffi::OsStrExt};
    use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW};

    let title: Vec<u16> = OsStr::new(title).encode_wide().chain(Some(0)).collect();
    let message: Vec<u16> = OsStr::new(message).encode_wide().chain(Some(0)).collect();
    // SAFETY: обе строки имеют UTF-16 NUL-terminated буферы, действующие на время вызова.
    let result = unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
    if result == 0 {
        let _ = writeln!(
            std::io::stderr().lock(),
            "не удалось показать системный диалог ошибки: {}",
            std::io::Error::last_os_error()
        );
    }
}

/// На Windows выбор Vulkan loader и ICD остаётся за системным окружением.
///
/// # Safety
///
/// Вызывайте эту функцию до создания любых потоков, чтобы сигнатура совпадала с
/// macOS-контрактом подготовки окружения.
pub unsafe fn prepare_vulkan_environment(_exe_dir: &Path) {}

/// Загружает системный Vulkan loader (`vulkan-1.dll`).
pub fn load_vulkan() -> Result<Entry, LoadingError> {
    // SAFETY: загружается системный Vulkan loader; Entry удерживает библиотеку живой.
    unsafe { Entry::load() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignoring_console_ctrl_c_succeeds_without_a_console_window() {
        ignore_console_interrupt().unwrap();
    }

    #[test]
    fn native_vulkan_requires_no_additional_platform_extensions() {
        assert!(INSTANCE_EXTENSIONS.is_empty());
        assert!(INSTANCE_FLAGS.is_empty());
        assert!(DEVICE_EXTENSIONS.is_empty());
    }

    #[test]
    fn cache_directory_uses_local_app_data_and_profile_fallback() {
        assert_eq!(
            user_cache_dir_with(|name| (name == "LOCALAPPDATA")
                .then(|| OsString::from(r"C:\Users\rve\AppData\Local"))),
            Some(PathBuf::from(r"C:\Users\rve\AppData\Local"))
        );
        assert_eq!(
            user_cache_dir_with(
                |name| (name == "USERPROFILE").then(|| OsString::from(r"C:\Users\rve"))
            ),
            Some(PathBuf::from(r"C:\Users\rve\AppData\Local"))
        );
        assert_eq!(user_cache_dir_with(|_| None), None);
    }

    #[test]
    fn data_directory_uses_roaming_app_data_and_profile_fallback() {
        assert_eq!(
            user_data_dir_with(
                |name| (name == "APPDATA").then(|| OsString::from(r"C:\Users\rve\AppData\Roaming"))
            ),
            Some(PathBuf::from(r"C:\Users\rve\AppData\Roaming"))
        );
        assert_eq!(
            user_data_dir_with(
                |name| (name == "USERPROFILE").then(|| OsString::from(r"C:\Users\rve"))
            ),
            Some(PathBuf::from(r"C:\Users\rve\AppData\Roaming"))
        );
        assert_eq!(user_data_dir_with(|_| None), None);
    }
}
