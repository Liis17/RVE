//! Передача внутреннего перетаскивания Project системному файловому drag-and-drop.

use crate::assets_fs::AssetsDir;
use engine_window::{Window, WindowEvent};
use std::path::PathBuf;

pub struct Export {
    paths: Vec<PathBuf>,
    preview: Vec<u8>,
}

/// Дочерние элементы выбранной папки передаются ОС вместе с папкой, один раз.
pub fn prepare(assets: &AssetsDir, paths: &[String], icon: &str) -> Result<Export, String> {
    if paths.is_empty() || paths.iter().any(String::is_empty) {
        return Err("нет файлов для перетаскивания".into());
    }
    let root = assets
        .root()
        .canonicalize()
        .map_err(|error| error.to_string())?;
    let selected: std::collections::BTreeSet<_> = paths.iter().collect();
    let mut files = Vec::new();
    for path in &selected {
        if selected
            .iter()
            .any(|parent| parent != path && path.starts_with(&format!("{parent}/")))
        {
            continue;
        }
        let file = assets
            .resolve(path)
            .and_then(|file| file.canonicalize())
            .map_err(|error| error.to_string())?;
        if file == root || !file.starts_with(&root) {
            return Err(format!("{path} находится вне файлов проекта"));
        }
        files.push(file);
    }
    Ok(Export {
        paths: files,
        preview: crate::icons::drag_preview_png(icon)?,
    })
}

/// При mouse capture Windows может прислать движение за границу до CursorLeft.
pub fn leaves_window(event: &WindowEvent, size: [u32; 2]) -> bool {
    match event {
        WindowEvent::CursorLeft { .. } => true,
        WindowEvent::CursorMoved { position, .. } => {
            position.x < 0.0
                || position.y < 0.0
                || position.x >= f64::from(size[0])
                || position.y >= f64::from(size[1])
        }
        _ => false,
    }
}

/// Во время OLE DragOver winit не отправляет CursorMoved: берём фактическую позицию.
#[cfg(windows)]
pub fn external_hover_position(window: &Window, pixels_per_point: f32) -> Option<egui::Pos2> {
    use windows_sys::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};
    let mut point = POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos writes only to the valid local POINT.
    if unsafe { GetCursorPos(&mut point) } == 0 {
        return None;
    }
    let origin = window.inner_position().ok()?;
    Some(egui::pos2(
        (point.x - origin.x) as f32 / pixels_per_point,
        (point.y - origin.y) as f32 / pixels_per_point,
    ))
}

/// Учитывает mouse-up в очереди, даже если egui ещё не обработал очередной кадр.
pub fn can_export(ctx: &egui::Context, input: &egui::RawInput) -> bool {
    let pressed = input
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            egui::Event::PointerButton {
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } => Some(*pressed),
            _ => None,
        })
        .unwrap_or_else(|| ctx.input(|i| i.pointer.primary_down()));
    pressed && egui::DragAndDrop::has_payload_of_type::<crate::state::AssetDrag>(ctx)
}

/// Системная сессия забирает mouse-up; egui должен отпустить кнопку и payload заранее.
pub fn release_pointer(ctx: &egui::Context, input: &mut egui::RawInput) {
    egui::DragAndDrop::clear_payload(ctx);
    let (pos, modifiers) =
        ctx.input(|i| (i.pointer.interact_pos().unwrap_or_default(), i.modifiers));
    input.events.push(egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers,
    });
    input.events.push(egui::Event::PointerGone);
}

#[derive(Default)]
pub struct NativeDrag {
    finished: Option<flume::Receiver<()>>,
}

impl NativeDrag {
    pub fn is_active(&self) -> bool {
        self.finished.is_some()
    }

    pub fn poll_finished(&mut self) -> bool {
        if self
            .finished
            .as_ref()
            .is_some_and(|rx| !matches!(rx.try_recv(), Err(flume::TryRecvError::Empty)))
        {
            self.finished = None;
            true
        } else {
            false
        }
    }

    /// Windows выполняет модальный OLE loop; macOS завершает сессию позднее callback-ом.
    pub fn start(
        &mut self,
        window: &Window,
        export: Export,
        wake: impl Fn() + Send + 'static,
    ) -> Result<(), String> {
        let (tx, rx) = flume::bounded(1);
        self.finished = Some(rx);
        let result = drag::start_drag(
            window,
            drag::DragItem::Files(export.paths),
            drag::Image::Raw(export.preview),
            move |_, _| {
                let _ = tx.try_send(());
                wake();
            },
            drag::Options {
                mode: drag::DragMode::Copy,
                ..Default::default()
            },
        );
        if let Err(error) = result {
            self.finished = None;
            return Err(error.to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Files(PathBuf);

    impl Files {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "rve-file-drag-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(root.join("папка/nested")).unwrap();
            std::fs::write(root.join("папка/nested/file.txt"), "inside").unwrap();
            std::fs::write(root.join("other.txt"), "outside").unwrap();
            Self(root)
        }
    }

    impl Drop for Files {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn export_includes_files_and_folders_once_without_changing_sources() {
        let files = Files::new();
        let assets = AssetsDir::new(&files.0);
        let export = prepare(
            &assets,
            &[
                "папка/nested/file.txt".into(),
                "other.txt".into(),
                "папка".into(),
                "other.txt".into(),
            ],
            "Folders/folder-files",
        )
        .unwrap();
        assert_eq!(
            export.paths,
            [
                files.0.join("other.txt").canonicalize().unwrap(),
                files.0.join("папка").canonicalize().unwrap()
            ]
        );
        assert!(export.preview.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(
            std::fs::read_to_string(files.0.join("папка/nested/file.txt")).unwrap(),
            "inside"
        );
        assert_eq!(
            std::fs::read_to_string(files.0.join("other.txt")).unwrap(),
            "outside"
        );
    }

    #[test]
    fn export_rejects_missing_invalid_and_empty_sources() {
        let files = Files::new();
        let assets = AssetsDir::new(&files.0);
        for paths in [
            vec![],
            vec![String::new()],
            vec!["missing.txt".into()],
            vec!["../outside.txt".into()],
            vec!["other.txt".into(), "missing.txt".into()],
        ] {
            assert!(prepare(&assets, &paths, "file").is_err());
        }
        assert!(prepare(&assets, &["other.txt".into()], "missing-icon").is_err());
    }

    #[test]
    fn only_crossing_the_client_boundary_requests_a_native_drag() {
        let device_id = winit::event::DeviceId::dummy();
        for (x, y, outside) in [
            (0.0, 0.0, false),
            (799.0, 599.0, false),
            (-1.0, 200.0, true),
            (200.0, -1.0, true),
            (800.0, 200.0, true),
            (200.0, 600.0, true),
        ] {
            let event = WindowEvent::CursorMoved {
                device_id,
                position: winit::dpi::PhysicalPosition::new(x, y),
            };
            assert_eq!(leaves_window(&event, [800, 600]), outside);
        }
        assert!(leaves_window(
            &WindowEvent::CursorLeft { device_id },
            [800, 600]
        ));
        assert!(!leaves_window(&WindowEvent::Focused(false), [800, 600]));
    }

    #[test]
    fn native_completion_and_disconnection_both_clear_the_active_session() {
        for disconnected in [false, true] {
            let (tx, rx) = flume::bounded(1);
            let mut session = NativeDrag { finished: Some(rx) };
            assert!(session.is_active());
            assert!(!session.poll_finished());
            if !disconnected {
                tx.send(()).unwrap();
            }
            drop(tx);
            assert!(session.poll_finished());
            assert!(!session.is_active());
            assert!(!session.poll_finished());
        }
    }

    #[test]
    fn handing_the_drag_to_the_os_releases_egui_even_without_a_mouse_up_event() {
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        let pos = egui::pos2(30.0, 40.0);
        input.events.push(egui::Event::PointerMoved(pos));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        let mut output = ctx.run_ui(input, |ui| {
            egui::DragAndDrop::set_payload(ui.ctx(), crate::state::AssetDrag("other.txt".into()));
        });
        output.textures_delta.clear();
        assert!(ctx.input(|i| i.pointer.primary_down()));
        let mut input = egui::RawInput::default();
        assert!(can_export(&ctx, &input));
        input.events.push(egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        // Native window events may arrive before egui has consumed the queued mouse-up.
        assert!(!can_export(&ctx, &input));
        input.events.clear();
        release_pointer(&ctx, &mut input);
        assert!(!egui::DragAndDrop::has_any_payload(&ctx));
        assert!(!can_export(&ctx, &input));
        let mut output = ctx.run_ui(input, |_| {});
        output.textures_delta.clear();
        assert!(!ctx.input(|i| i.pointer.primary_down()));
        assert!(ctx.input(|i| i.pointer.latest_pos().is_none()));
    }
}
