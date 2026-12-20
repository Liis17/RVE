# Window and file dialogs

Keep the dialog ID and poll on subsequent frames. A successful request does not guarantee a file selection.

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

### FileDialog::title

Set the optional dialog title and return the updated request.

```rust
pub fn title(mut self, title: impl Into<String>) -> Self;
```

### FileDialog::directory

Set the initial directory and return the updated request.

```rust
pub fn directory(mut self, directory: impl Into<String>) -> Self;
```

### FileDialog::file_name

Set the suggested file name and return the updated request.

```rust
pub fn file_name(mut self, file_name: impl Into<String>) -> Self;
```

### FileDialog::filter

Adds an extension filter; extensions are given without a dot.

```rust
pub fn filter(mut self, name: impl Into<String>, extensions: &[&str]) -> Self;
```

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

### Context::take_screenshot

Stages a PNG screenshot of the window. `None` saves into the project's screenshot folder.

```rust
pub fn take_screenshot(&mut self, path: Option<&str>) -> bool;
```

### Context::open_file_dialog

Stages a system file dialog that opens after this frame; read the result with `Self::poll_file_dialog`. Returns `None` when the host rejects the request.

```rust
pub fn open_file_dialog(&mut self, dialog: &FileDialog) -> Option<FileDialogId>;
```

### Context::poll_file_dialog

Reads a dialog result. A `Done` result is consumed when this callback succeeds, so the next frame reports the id as unknown and the host fails that call.

```rust
pub fn poll_file_dialog(&mut self, id: FileDialogId) -> Option<FileDialogPoll>;
```

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _dt: f32) {
        ctx.log_info(ctx.is_fullscreen().to_string());
    }
}
```

```rust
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

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
