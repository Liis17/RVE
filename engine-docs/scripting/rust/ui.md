# User interface

Resolve element IDs within a canvas. For the second example attach a UI canvas containing a text element named score. Discard handles when closing it.

## Concepts

Resolve the canvas first, then look up elements by ID within that canvas. Handle an absent canvas before issuing UI requests.

## Reference

### UiError

Failure of a UI call.

```rust
pub enum UiError {
    /// The host does not provide UI callbacks.
    Unavailable,
    /// The host refused the call: a stale handle, an unsupported property, or a write outside
    /// lifecycle calls.
    Rejected,
    /// The value does not fit the property, for example a non-finite number or a bad index.
    InvalidInput,
}
```

### Canvas

Handle of an open canvas. A closed canvas's handle is rejected, even if its slot is reused.

```rust
pub struct Canvas {
    // opaque
}
```

### Element

Handle of one element of a canvas.

```rust
pub struct Element {
    // opaque
}
```

### Element::canvas

The canvas that contains this element.

```rust
pub fn canvas(self) -> Canvas;
```

### UiValue

Value of an element. A dropdown index counts from zero.

```rust
pub enum UiValue {
    Number(f64),
    Bool(bool),
    Index(usize),
    Text(String),
    Color([u8; 4]),
}
```

### UiEventKind

Kind of a UI event.

```rust
pub enum UiEventKind {
    Click,
    ValueChanged,
    Submit,
    Cancel,
    Focus,
    Blur,
    HoverEnter,
    HoverExit,
}
```

### UiEvent

UI event delivered to `Script::on_ui_event`.

```rust
use rve_sdk::{Canvas, Element, UiEventKind, UiValue};

pub struct UiEvent {
    pub kind: UiEventKind,
    pub canvas: Canvas,
    pub element: Element,
    /// Identifier of the element in its document.
    pub element_id: String,
    /// Value carried by the event, when the kind has one.
    pub value: Option<UiValue>,
}
```

### UiRect

Rectangle of an element in canvas units: anchors, pivot, and offsets.

```rust
pub struct UiRect {
    pub anchor_min: [f32; 2],
    pub anchor_max: [f32; 2],
    pub pivot: [f32; 2],
    pub offset_min: [f32; 2],
    pub offset_max: [f32; 2],
}
```

### Ui

Call-scoped UI access from `Context::ui`. Every method returns `UiError::Unavailable` when the host has no UI callbacks.

```rust
pub struct Ui<'a> {
    // opaque
}
```

### Ui::open

Opens a preloaded `.rveui` document as a canvas owned by this object.

```rust
pub fn open(&self, path: &str) -> Result<Canvas, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `path` | `&str` | Required |

### Ui::close

Closes a canvas at the end of this call; later calls in the same callback see it closed.

```rust
pub fn close(&self, canvas: Canvas) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |

### Ui::canvas_of

The canvas of an object's `ui_canvas` component, if it is open.

```rust
pub fn canvas_of(&self, object: Object) -> Option<Canvas>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `object` | `Object` | Required |

### Ui::focused

The element that has focus, if any.

```rust
pub fn focused(&self) -> Option<Element>;
```

### Ui::pointer_over

Whether the pointer was over interactive UI on the last update.

```rust
pub fn pointer_over(&self) -> bool;
```

### Ui::find

The element with this identifier, or `None` when the canvas has no such element.

```rust
pub fn find(&self, canvas: Canvas, id: &str) -> Result<Option<Element>, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |
| `id` | `&str` | Required |

### Ui::canvas_visible

Whether the canvas is visible.

```rust
pub fn canvas_visible(&self, canvas: Canvas) -> Result<bool, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |

### Ui::set_canvas_visible

Show or hide this canvas without closing it.

```rust
pub fn set_canvas_visible(&self, canvas: Canvas, visible: bool) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |
| `visible` | `bool` | Required |

### Ui::canvas_layer

Drawing layer of the canvas; higher layers draw above lower ones.

```rust
pub fn canvas_layer(&self, canvas: Canvas) -> Result<i32, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |

### Ui::set_canvas_layer

Assign the signed draw layer for this canvas.

```rust
pub fn set_canvas_layer(&self, canvas: Canvas, layer: i32) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `canvas` | `Canvas` | Required |
| `layer` | `i32` | Required |

### Ui::text

Text of a `Text` or `InputField` element.

```rust
pub fn text(&self, element: Element) -> Result<String, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_text

Replace the text of a compatible element.

```rust
pub fn set_text(&self, element: Element, text: &str) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `text` | `&str` | Required |

### Ui::value

Value of a slider, progress bar, toggle, dropdown, or input field. `None` for a dropdown without a selection.

```rust
pub fn value(&self, element: Element) -> Result<Option<UiValue>, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_value

Assign a value matching the control type. Invalid numbers or indices can return InvalidInput.

```rust
pub fn set_value(&self, element: Element, value: UiValue) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `value` | `UiValue` | Required |

### Ui::element_visible

Read the visibility flag of this element.

```rust
pub fn element_visible(&self, element: Element) -> Result<bool, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_element_visible

Show or hide this element.

```rust
pub fn set_element_visible(&self, element: Element, visible: bool) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `visible` | `bool` | Required |

### Ui::interactable

Read whether interaction is enabled for the element.

```rust
pub fn interactable(&self, element: Element) -> Result<bool, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_interactable

Enable or disable user interaction with the element.

```rust
pub fn set_interactable(&self, element: Element, interactable: bool) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `interactable` | `bool` | Required |

### Ui::color

Tint color of the element as sRGB bytes.

```rust
pub fn color(&self, element: Element) -> Result<[u8; 4], UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_color

Set the red, green, blue and alpha channels as bytes from 0 through 255.

```rust
pub fn set_color(&self, element: Element, color: [u8; 4]) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `color` | `[u8; 4]` | Required |

### Ui::set_image

Replaces the image of an `Image` or `Button` element with a declared `.png` path.

```rust
pub fn set_image(&self, element: Element, path: &str) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `path` | `&str` | Required |

### Ui::rect

Read the layout anchors, pivot and offsets.

```rust
pub fn rect(&self, element: Element) -> Result<UiRect, UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::set_rect

Replace the layout anchors, pivot and offsets together.

```rust
pub fn set_rect(&self, element: Element, rect: UiRect) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `rect` | `UiRect` | Required |

### Ui::set_options

Replaces the options of a dropdown; the selection is kept only while its index remains.

```rust
pub fn set_options(&self, element: Element, options: &[&str]) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |
| `options` | `&[&str]` | Required |

### Ui::focus

Moves focus to a focusable element.

```rust
pub fn focus(&self, element: Element) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `element` | `Element` | Required |

### Ui::language

Current UI language code; `None` without project string tables or on hosts before ABI v27.

```rust
pub fn language(&self) -> Option<String>;
```

### Ui::set_language

Switches the UI language of every canvas; keys missing in it fall back to the default language, then to the key itself. Unknown languages are rejected.

```rust
pub fn set_language(&self, language: &str) -> Result<(), UiError>;
```

| Parameter | Type | Requirement |
|---|---|---|
| `language` | `&str` | Required |

## Examples

Use the [Probe crate](getting-started.md) and replace its entire `impl Script for Probe` in `Scripts/src/lib.rs` with either implementation. Keep the factory, imports and export.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if ctx.ui().pointer_over() {
            ctx.log_info("Over UI");
        }
    }
}
```

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let ui = ctx.ui();
        if let Some(c) = ui.canvas_of(ctx.object()) {
            if let Ok(Some(label)) = ui.find(c, "score") {
                if let Err(e) = ui.set_text(label, "Score 0") {
                    ctx.log_warn(e.to_string());
                }
            }
        }
    }
}
```

Give a visible canvas a button with ID `resume`. Focus it only when it can accept input.

```rust
use rve_sdk::{Context, Script, UiError};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let ui = ctx.ui();
        let Some(canvas) = ui.canvas_of(ctx.object()) else { return };
        let focus = || -> Result<(), UiError> {
            if !ui.canvas_visible(canvas)? { return Ok(()); }
            if let Some(button) = ui.find(canvas, "resume")? {
                if ui.element_visible(button)? && ui.interactable(button)? {
                    ui.focus(button)?;
                }
            }
            Ok(())
        };
        if let Err(e) = focus() { ctx.log_warn(e.to_string()); }
    }
}
```

## Pitfalls

A failed lookup and a missing element are different outcomes. Resolve handles again after replacing the owning object.

## See also

[SDK index](README.md) · [Execution model](../lifecycle.md)
