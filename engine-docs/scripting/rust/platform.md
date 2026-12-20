# Window and file dialogs

Keep the dialog ID and poll on subsequent frames. A successful request does not guarantee a file selection.

## Concepts

Window state belongs to the host. Read it through the current context and request changes from the scripts thread.

## Reference

### FileDialogKind

Kind of a system file dialog.

```rust
pub enum FileDialogKind {
    /// Pick one existing file.
    OpenFile,
    /// Pick several existing files.
    OpenFiles,
    /// Choose a path to save a file.
    SaveFile,
    /// Pick a folder.
    PickFolder,
}
```

### FileDialogFilter

Extension filter shown by a file dialog.

```rust
pub struct FileDialogFilter {
    pub name: String,
    /// Extensions without a leading dot, for example `"png"`.
    pub extensions: Vec<String>,
}
```

### FileDialog

System file dialog parameters; unset values leave the choice to the system.

```rust
use rve_sdk::{FileDialogFilter, FileDialogKind};

pub struct FileDialog {
    pub kind: FileDialogKind,
    pub title: Option<String>,
    /// Initial folder.
    pub directory: Option<String>,
    /// Suggested file name.
    pub file_name: Option<String>,
    pub filters: Vec<FileDialogFilter>,
}
```

### FileDialog::new

Creates a dialog of `kind` with system defaults.

```rust
pub fn new(kind: FileDialogKind) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `kind` | `FileDialogKind` | Required |

### FileDialog::title

Set the optional dialog title and return the updated request.

```rust
pub fn title(mut self, title: impl Into<String>) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `title` | `impl Into<String>` | Required |

### FileDialog::directory

Set the initial directory and return the updated request.

```rust
pub fn directory(mut self, directory: impl Into<String>) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `directory` | `impl Into<String>` | Required |

### FileDialog::file_name

Set the suggested file name and return the updated request.

```rust
pub fn file_name(mut self, file_name: impl Into<String>) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `file_name` | `impl Into<String>` | Required |

### FileDialog::filter

Adds an extension filter; extensions are given without a dot.

```rust
pub fn filter(mut self, name: impl Into<String>, extensions: &[&str]) -> Self;
```

| Parameter | Type | Requirement |
|---|---|---|
| `name` | `impl Into<String>` | Required |
| `extensions` | `&[&str]` | Required |

### FileDialogId

Identifier of a file dialog opened by `Context::open_file_dialog`.

```rust
pub struct FileDialogId; // opaque
```

### FileDialogId::get

Raw host id, stable for the lifetime of the script host.

```rust
pub fn get(self) -> u64;
```

### FileDialogPoll

Result of `Context::poll_file_dialog`.

```rust
use std::path::PathBuf;

pub enum FileDialogPoll {
    /// The dialog is still open.
    Pending,
    /// Selected paths; empty when the user cancelled the dialog.
    Done(Vec<PathBuf>),
}
```

### Context::is_fullscreen

Returns whether the window is in borderless fullscreen; `false` without a window or on hosts older than ABI v24.

```rust
pub fn is_fullscreen(&self) -> bool;
```

### Context::set_fullscreen

Stages a borderless fullscreen change applied after this frame.

```rust
pub fn set_fullscreen(&mut self, fullscreen: bool) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `fullscreen` | `bool` | Required |

### Context::take_screenshot

Stages a PNG screenshot of the window. `None` saves into the project's screenshot folder.

```rust
pub fn take_screenshot(&mut self, path: Option<&str>) -> bool;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `Option<&str>` | Pass `None` to omit |

### Context::open_file_dialog

Stages a system file dialog that opens after this frame; read the result with `Self::poll_file_dialog`. Returns `None` when the host rejects the request.

```rust
pub fn open_file_dialog(&mut self, dialog: &FileDialog) -> Option<FileDialogId>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `dialog` | `&FileDialog` | Required |

### Context::poll_file_dialog

Reads a dialog result. A `Done` result is consumed when this callback succeeds, so the next frame reports the id as unknown and the host fails that call.

```rust
pub fn poll_file_dialog(&mut self, id: FileDialogId) -> Option<FileDialogPoll>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `id` | `FileDialogId` | Required |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        ctx.log_info(ctx.is_fullscreen().to_string());
    }
}
```

```rust
use rve_sdk::{Context, Key, Script};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if ctx.input().key_pressed(Key::Space) {
            let next = !ctx.is_fullscreen();
            if !ctx.set_fullscreen(next) {
                ctx.log_warn("Fullscreen request refused");
            }
        }
    }
}
```

To prompt for a text file, replace `struct Probe;` with `struct Probe(Option<FileDialogId>);` and construct `Probe(None)` in the factory. Keep the request ID until the player responds.

```rust
use rve_sdk::{Context, FileDialog, FileDialogId, FileDialogKind, FileDialogPoll, Script};

struct Probe(Option<FileDialogId>);

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let dialog = FileDialog::new(FileDialogKind::OpenFile)
            .title("Choose notes").filter("Text", &["txt"]);
        self.0 = ctx.open_file_dialog(&dialog);
        if self.0.is_none() { ctx.log_warn("Dialog unavailable"); }
    }
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let Some(id) = self.0.take() else { return };
        match ctx.poll_file_dialog(id) {
            Some(FileDialogPoll::Pending) => self.0 = Some(id),
            Some(FileDialogPoll::Done(paths)) => ctx.log_info(format!("Selected {paths:?}")),
            None => ctx.log_warn("Dialog unavailable"),
        }
    }
}
```

### Capture a frame on F12

Use this Probe implementation in a windowed game to save a PNG in the default screenshot folder.

```rust
use rve_sdk::{Context, Script, Key};

struct Probe;

impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        if ctx.input().key_pressed(Key::F12) && !ctx.take_screenshot(None) {
            ctx.log_info("Screenshot request rejected");
        }
    }
}
```

## Pitfalls

A headless server has no window. Handle refused requests and avoid toggling fullscreen every frame while a key is held.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
