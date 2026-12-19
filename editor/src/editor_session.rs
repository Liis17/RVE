//! Состояние сеанса редактора; не влияет на стартовую сцену игры.
use engine_files::VirtualPath;
use engine_window::{PhysicalSize, Window};
use std::path::Path;

const LAST_SCENE: &str = ".rve/editor/last-scene.json";

pub fn last_scene(root: &Path) -> Option<String> {
    let contents = std::fs::read(root.join(LAST_SCENE)).ok()?;
    let path = serde_json::from_slice::<String>(&contents).ok()?;
    let path = VirtualPath::parse(&path).ok()?;
    path.as_str()
        .to_ascii_lowercase()
        .ends_with(".rvescene")
        .then(|| path.as_str().to_owned())
}

pub fn remember_scene(root: &Path, path: &str) -> Result<(), String> {
    if !path.to_ascii_lowercase().ends_with(".rvescene") {
        return Ok(());
    }
    if last_scene(root).as_deref() == Some(path) {
        return Ok(());
    }
    let file = root.join(LAST_SCENE);
    if let Some(dir) = file.parent() {
        std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    }
    let bytes = serde_json::to_vec(path).map_err(|error| error.to_string())?;
    crate::scene_edit::write_atomic(&file, &bytes)
}

pub fn logical_window_size(size: PhysicalSize<u32>, scale: f64) -> Option<[u32; 2]> {
    if !scale.is_finite() || scale <= 0.0 || size.width == 0 || size.height == 0 {
        return None;
    }
    Some([
        (f64::from(size.width) / scale).round().max(1.0) as u32,
        (f64::from(size.height) / scale).round().max(1.0) as u32,
    ])
}

// All coordinates and decoration sizes are physical pixels relative to the virtual desktop.
fn rect_position(origin: i32, work: u32, window: u32) -> i32 {
    (i64::from(origin) + i64::from(work.saturating_sub(window)) / 2)
        .clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub fn place_window(window: &Window, saved: Option<[u32; 2]>) {
    let Some(monitor) = window
        .primary_monitor()
        .or_else(|| window.current_monitor())
    else {
        return;
    };
    let p = monitor.position();
    let m = monitor.size();
    let (x, y, width, height) = primary_work_area((p.x, p.y), monitor.scale_factor())
        .unwrap_or((p.x, p.y, m.width, m.height));
    let inner = window.inner_size();
    let outer = window.outer_size();
    let borders = [
        outer.width.saturating_sub(inner.width),
        outer.height.saturating_sub(inner.height),
    ];
    let scale = monitor.scale_factor();
    let target = saved.map_or([inner.width, inner.height], |size| {
        size.map(|value| (f64::from(value) * scale).round() as u32)
    });
    let desired = PhysicalSize::new(
        target[0].clamp(1, width.saturating_sub(borders[0]).max(1)),
        target[1].clamp(1, height.saturating_sub(borders[1]).max(1)),
    );
    let size = if inner == desired {
        inner
    } else {
        window.request_inner_size(desired).unwrap_or(desired)
    };
    let mut position = p;
    position.x = rect_position(x, width, size.width.saturating_add(borders[0]));
    position.y = rect_position(y, height, size.height.saturating_add(borders[1]));
    window.set_outer_position(position);
}

#[cfg(windows)]
fn primary_work_area(_: (i32, i32), _: f64) -> Option<(i32, i32, u32, u32)> {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW},
    };
    let mut rect = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: SPI_GETWORKAREA writes one RECT to the output pointer.
    let ok =
        unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut rect as *mut RECT).cast(), 0) };
    let w = u32::try_from(i64::from(rect.right) - i64::from(rect.left)).ok()?;
    let h = u32::try_from(i64::from(rect.bottom) - i64::from(rect.top)).ok()?;
    (ok != 0 && w > 0 && h > 0).then_some((rect.left, rect.top, w, h))
}

#[cfg(target_os = "macos")]
fn primary_work_area(origin: (i32, i32), scale: f64) -> Option<(i32, i32, u32, u32)> {
    use objc2_app_kit::NSScreen;
    use objc2_foundation::MainThreadMarker;
    let marker = MainThreadMarker::new()?;
    // AppKit lists the primary display (the menu-bar display) first; mainScreen may instead
    // follow keyboard focus. Convert the bottom-left AppKit offsets to top-left winit pixels.
    let screens = NSScreen::screens(marker);
    let screen = unsafe { screens.firstObject()? };
    let (frame, visible) = (screen.frame(), screen.visibleFrame());
    let left = ((visible.origin.x - frame.origin.x) * scale).round() as i32;
    let top = ((frame.origin.y + frame.size.height - visible.origin.y - visible.size.height)
        * scale)
        .round() as i32;
    Some((
        origin.0.saturating_add(left),
        origin.1.saturating_add(top),
        (visible.size.width * scale).round() as u32,
        (visible.size.height * scale).round() as u32,
    ))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn primary_work_area(_: (i32, i32), _: f64) -> Option<(i32, i32, u32, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_size_handles_dpi_and_rejects_minimize() {
        assert_eq!(
            logical_window_size(PhysicalSize::new(1500, 900), 1.5),
            Some([1000, 600])
        );
        assert_eq!(logical_window_size(PhysicalSize::new(1500, 0), 1.5), None);
    }

    #[test]
    fn centering_uses_signed_desktop_origin() {
        assert_eq!(rect_position(-1920, 1920, 1200), -1560);
        assert_eq!(rect_position(80, 100, 120), 80);
    }
}
