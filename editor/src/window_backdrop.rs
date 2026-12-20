//! Windows DWM system backdrop for the main editor window. Vulkan must also accept window alpha.

use crate::settings::WindowBackdrop;

impl WindowBackdrop {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Solid => "Solid",
            Self::Mica => "Mica",
            Self::Acrylic => "Acrylic",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Effect {
    #[default]
    Solid,
    PendingSurface,
    SystemMaterial,
    UnsupportedWindows,
    UnsupportedSurface,
    NativeFailure,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Session {
    pub(crate) requested: WindowBackdrop,
    pub(crate) effect: Effect,
}

impl Session {
    pub(crate) fn description(self) -> &'static str {
        match self.effect {
            Effect::Solid => "Solid (off).",
            Effect::PendingSurface => "Solid until the Vulkan surface is ready.",
            Effect::SystemMaterial => match self.requested {
                WindowBackdrop::Mica => "Mica requested. Windows controls the visible effect.",
                WindowBackdrop::Acrylic => {
                    "Acrylic requested. Windows controls the visible effect."
                }
                WindowBackdrop::Solid => "Solid (off).",
            },
            Effect::UnsupportedWindows => {
                "Using Solid. System backdrops require Windows 11 22H2 or later."
            }
            Effect::UnsupportedSurface => {
                "Using Solid. The Vulkan driver did not enable a premultiplied 8-bit alpha swapchain."
            }
            Effect::NativeFailure => {
                "Using Solid. Windows could not apply the backdrop; see Console."
            }
        }
    }

    pub(crate) fn shows_dock_gaps(self) -> bool {
        self.requested != WindowBackdrop::Solid && self.effect == Effect::SystemMaterial
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DwmError {
    Query(i32),
    Attribute(i32),
    Frame(i32),
}

impl std::fmt::Display for DwmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (api, hr) = match *self {
            Self::Query(hr) => ("DwmGetWindowAttribute", hr),
            Self::Attribute(hr) => ("DwmSetWindowAttribute", hr),
            Self::Frame(hr) => ("DwmExtendFrameIntoClientArea", hr),
        };
        write!(f, "{api}: HRESULT 0x{:08X}", hr as u32)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NativeError {
    WindowHandle,
    Unsupported(i32),
    Setup {
        source: DwmError,
        rollback: Option<DwmError>,
    },
}

impl std::fmt::Display for NativeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WindowHandle => f.write_str("the main window has no Win32 handle"),
            Self::Unsupported(hr) => DwmError::Query(*hr).fmt(f),
            Self::Setup { source, rollback } => {
                source.fmt(f)?;
                if let Some(error) = rollback {
                    write!(f, "; restoring the original window style failed: {error}")?;
                }
                Ok(())
            }
        }
    }
}

trait DwmWindow {
    fn get_backdrop(&self) -> Result<i32, DwmError>;
    fn set_backdrop(&self, value: i32) -> Result<(), DwmError>;
    fn extend_frame(&self, enabled: bool) -> Result<(), DwmError>;
}

// Values of the documented DWM_SYSTEMBACKDROP_TYPE enum.
const MAIN_WINDOW: i32 = 2;
const TRANSIENT_WINDOW: i32 = 3;
const E_INVALIDARG: i32 = 0x80070057u32 as i32;
const E_NOTIMPL: i32 = 0x80004001u32 as i32;

fn install(window: &impl DwmWindow, mode: WindowBackdrop) -> Result<Option<i32>, NativeError> {
    let value = match mode {
        WindowBackdrop::Solid => return Ok(None),
        WindowBackdrop::Mica => MAIN_WINDOW,
        WindowBackdrop::Acrylic => TRANSIENT_WINDOW,
    };
    // Probe the documented attribute rather than reading a potentially compatibility-shimmed
    // Windows version. No window state is changed if the probe fails.
    let original = window.get_backdrop().map_err(|source| match source {
        DwmError::Query(hr @ (E_INVALIDARG | E_NOTIMPL)) => NativeError::Unsupported(hr),
        source => NativeError::Setup {
            source,
            rollback: None,
        },
    })?;
    if let Err(source) = window
        .extend_frame(true)
        .and_then(|()| window.set_backdrop(value))
    {
        return Err(NativeError::Setup {
            source,
            rollback: restore(window, original).err(),
        });
    }
    Ok(Some(original))
}

fn restore(window: &impl DwmWindow, original: i32) -> Result<(), DwmError> {
    // The regular editor window has no extended client margins. Attempt both restorations
    // even if one fails and preserve the original attribute rather than guessing at DWMSBT_NONE.
    let frame = window.extend_frame(false);
    let backdrop = window.set_backdrop(original);
    frame.and(backdrop)
}

#[cfg(windows)]
mod win32 {
    use super::*;
    use std::mem::size_of_val;
    use std::sync::Arc;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::Graphics::Dwm::{
        DWMSBT_MAINWINDOW, DWMSBT_TRANSIENTWINDOW, DWMWA_SYSTEMBACKDROP_TYPE,
        DwmExtendFrameIntoClientArea, DwmGetWindowAttribute, DwmSetWindowAttribute,
    };
    use windows_sys::Win32::UI::Controls::MARGINS;
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use winit::window::Window;

    const _: () = {
        assert!(MAIN_WINDOW == DWMSBT_MAINWINDOW);
        assert!(TRANSIENT_WINDOW == DWMSBT_TRANSIENTWINDOW);
    };

    struct DwmHandle(HWND);

    impl DwmWindow for DwmHandle {
        fn get_backdrop(&self) -> Result<i32, DwmError> {
            let mut original = 0_i32;
            // SAFETY: the caller holds the main Window on its event-loop thread, and DWM
            // accepts an initialized i32-sized output for this attribute.
            let hr = unsafe {
                DwmGetWindowAttribute(
                    self.0,
                    DWMWA_SYSTEMBACKDROP_TYPE as u32,
                    (&raw mut original).cast(),
                    size_of_val(&original) as u32,
                )
            };
            if hr < 0 {
                return Err(DwmError::Query(hr));
            }
            Ok(original)
        }

        fn set_backdrop(&self, value: i32) -> Result<(), DwmError> {
            // SAFETY: the owned HWND is live for this call; this attribute takes an i32.
            let hr = unsafe {
                DwmSetWindowAttribute(
                    self.0,
                    DWMWA_SYSTEMBACKDROP_TYPE as u32,
                    (&raw const value).cast(),
                    size_of_val(&value) as u32,
                )
            };
            if hr < 0 {
                return Err(DwmError::Attribute(hr));
            }
            Ok(())
        }

        fn extend_frame(&self, enabled: bool) -> Result<(), DwmError> {
            let margin = if enabled { -1 } else { 0 };
            let margins = MARGINS {
                cxLeftWidth: margin,
                cxRightWidth: margin,
                cyTopHeight: margin,
                cyBottomHeight: margin,
            };
            // SAFETY: the owned HWND is live, and margins is initialized for the entire call.
            let hr = unsafe { DwmExtendFrameIntoClientArea(self.0, &margins) };
            if hr < 0 {
                return Err(DwmError::Frame(hr));
            }
            Ok(())
        }
    }

    pub(crate) struct AppliedBackdrop {
        // Keep the HWND live through restoration. Never transfer this object to another thread.
        _window: Arc<Window>,
        handle: DwmHandle,
        original: Option<i32>,
    }

    impl AppliedBackdrop {
        pub(crate) fn apply(
            window: &Arc<Window>,
            mode: WindowBackdrop,
        ) -> Result<Option<Self>, NativeError> {
            if mode == WindowBackdrop::Solid {
                return Ok(None);
            }
            let handle = window
                .window_handle()
                .map_err(|_| NativeError::WindowHandle)?;
            let RawWindowHandle::Win32(win32) = handle.as_raw() else {
                return Err(NativeError::WindowHandle);
            };
            let handle = DwmHandle(win32.hwnd.get() as HWND);
            Ok(install(&handle, mode)?.map(|original| Self {
                _window: Arc::clone(window),
                handle,
                original: Some(original),
            }))
        }

        pub(crate) fn restore_original(&mut self) -> Result<(), DwmError> {
            let Some(original) = self.original else {
                return Ok(());
            };
            restore(&self.handle, original)?;
            self.original = None;
            Ok(())
        }
    }

    impl Drop for AppliedBackdrop {
        fn drop(&mut self) {
            if let Err(error) = self.restore_original() {
                eprintln!("Could not restore the editor's native window backdrop: {error}");
            }
        }
    }
}

#[cfg(windows)]
pub(crate) use win32::AppliedBackdrop;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Debug, PartialEq, Eq)]
    enum Call {
        Read,
        Frame(bool),
        Value(i32),
    }

    struct MockDwm {
        calls: RefCell<Vec<Call>>,
        failure: Option<DwmError>,
    }

    impl DwmWindow for MockDwm {
        fn get_backdrop(&self) -> Result<i32, DwmError> {
            self.calls.borrow_mut().push(Call::Read);
            match self.failure {
                Some(error @ DwmError::Query(_)) => Err(error),
                _ => Ok(4), // The original style must be put back, not just cleared.
            }
        }

        fn set_backdrop(&self, value: i32) -> Result<(), DwmError> {
            self.calls.borrow_mut().push(Call::Value(value));
            match self.failure {
                Some(error @ DwmError::Attribute(_)) if value != 4 => Err(error),
                _ => Ok(()),
            }
        }

        fn extend_frame(&self, enabled: bool) -> Result<(), DwmError> {
            self.calls.borrow_mut().push(Call::Frame(enabled));
            match self.failure {
                Some(error @ DwmError::Frame(_)) if enabled => Err(error),
                _ => Ok(()),
            }
        }
    }

    #[test]
    fn solid_is_noop_and_each_material_restores_the_exact_original_value() {
        let native = MockDwm {
            calls: RefCell::default(),
            failure: None,
        };
        assert_eq!(install(&native, WindowBackdrop::Solid), Ok(None));
        assert!(native.calls.borrow().is_empty());
        for (mode, expected) in [(WindowBackdrop::Mica, 2), (WindowBackdrop::Acrylic, 3)] {
            let original = install(&native, mode).unwrap().unwrap();
            restore(&native, original).unwrap();
            assert_eq!(
                native.calls.take(),
                [
                    Call::Read,
                    Call::Frame(true),
                    Call::Value(expected),
                    Call::Frame(false),
                    Call::Value(4),
                ]
            );
        }
    }

    #[test]
    fn native_failure_does_not_leave_the_extended_frame_or_partial_backdrop() {
        assert_eq!(
            NativeError::WindowHandle.to_string(),
            "the main window has no Win32 handle"
        );
        let native = MockDwm {
            calls: RefCell::default(),
            failure: Some(DwmError::Query(E_INVALIDARG)),
        };
        assert_eq!(
            install(&native, WindowBackdrop::Acrylic),
            Err(NativeError::Unsupported(E_INVALIDARG))
        );
        assert_eq!(native.calls.take(), [Call::Read]);
        for (source, calls) in [
            (
                DwmError::Frame(-1),
                vec![
                    Call::Read,
                    Call::Frame(true),
                    Call::Frame(false),
                    Call::Value(4),
                ],
            ),
            (
                DwmError::Attribute(-1),
                vec![
                    Call::Read,
                    Call::Frame(true),
                    Call::Value(3),
                    Call::Frame(false),
                    Call::Value(4),
                ],
            ),
        ] {
            let native = MockDwm {
                calls: RefCell::default(),
                failure: Some(source),
            };
            assert_eq!(
                install(&native, WindowBackdrop::Acrylic),
                Err(NativeError::Setup {
                    source,
                    rollback: None,
                })
            );
            assert_eq!(native.calls.take(), calls);
        }
    }
}
