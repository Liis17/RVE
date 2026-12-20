# Scripting UI

Use `rve.ui` in Lua and `ctx.ui() -> Ui<'_>` in Rust. A `Canvas` handle identifies an instance. An `Element` belongs to that instance, available in Rust through `element.canvas()`.

## Concepts

The scene loads declared documents. A component canvas belongs to its object. Opening a document creates another canvas owned by the caller's object. Despawning the owner closes its canvases. Within a callback, reads see pending edits and closing immediately invalidates handles. A failed callback rolls back UI changes.

## Reference

In the tables `c` means Canvas and `e` means Element. Lua uses colon calls on handles. Rust calls the listed methods on `ctx.ui()` with strings passed as `&str`. Unless marked direct, Rust results are `Result<T, UiError>` with `T` given below. Writes return unit on success and Lua writes return no value. Optional results use Lua nil or Rust `Option`.

| Lua | Rust | Result or effect |
|---|---|---|
| `rve.ui.open(path)` | `open(path)` | Canvas from preloaded document |
| `rve.ui.close(c)` | `close(c)` | Close instance |
| `rve.ui.canvas(object)` | `canvas_of(object)` | Direct optional component canvas |
| `rve.ui.focused()` | `focused()` | Direct optional element |
| `rve.ui.pointer_over()` | `pointer_over()` | Direct bool for pointer over UI |
| `rve.ui.language()` | `language()` | Direct optional String, absent without tables |
| `rve.ui.set_language(name)` | `set_language(name)` | Switch to a configured language |
| `c:find(id)` | `find(c,id)` | Optional element. Lua exposes `e.id` |
| `c:visible()`, `c:set_visible(b)` | `canvas_visible(c)`, `set_canvas_visible(c,b)` | bool |
| `c:layer()`, `c:set_layer(n)` | `canvas_layer(c)`, `set_canvas_layer(c,n)` | i32 |

| Lua | Rust | Property |
|---|---|---|
| `e:get_text()`, `e:set_text(s)` | `text(e)`, `set_text(e,s)` | String on text or input field |
| `e:get_value()`, `e:set_value(v)` | `value(e)`, `set_value(e,v)` | Optional read, typed write |
| `e:get_visible()`, `e:set_visible(b)` | `element_visible(e)`, `set_element_visible(e,b)` | bool |
| `e:get_interactable()`, `e:set_interactable(b)` | `interactable(e)`, `set_interactable(e,b)` | bool |
| `e:get_color()`, `e:set_color(rgba)` | `color(e)`, `set_color(e,rgba)` | Lua table with named r,g,b,a bytes or Rust `[u8; 4]` |
| `e:set_image(path)` | `set_image(e,path)` | Declared PNG for image or normal button state |
| `e:get_rect()`, `e:set_rect(rect)` | `rect(e)`, `set_rect(e,rect)` | Lua table or `UiRect` |
| `e:set_options(strings)` | `set_options(e,strings)` | Replace dropdown labels with an array or `&[&str]` |
| `e:focus()` | `focus(e)` | Request focus |

`UiRect` has `anchor_min`, `anchor_max`, `pivot`, `offset_min`, `offset_max` as `[f32; 2]`. Lua accepts partial fields with named `x` and `y` pairs. See [layout constraints](rveui-format.md). Color affects the panel, text, input or dropdown foreground, image tint, normal button tint, toggle checkmark or slider/progress fill.

`UiValue` maps slider and progress to `Number(f64)` clamped to the widget range, toggle to `Bool(bool)`, input to `Text(String)` and dropdown to `Index(usize)`. Lua uses numbers, booleans and strings directly. **Lua selection starts at 1. Rust and TOML start at 0.** No selection reads nil or None. Use the color methods for `Color([u8; 4])`.

### Events

The owner receives `function Script:on_ui_event(event)` or `fn on_ui_event(&mut self, ctx: &mut Context<'_>, event: UiEvent)`. Fields are `canvas`, `element`, `id` (Rust `element_id: String`), `kind` and optional `value`. Focus or blur queued by script edits can arrive next update.

| Lua / Rust UiEventKind | Meaning |
|---|---|
| `click` / `Click` | Activation |
| `value_changed` / `ValueChanged` | User edit with the new value |
| `submit` / `Submit` | Submit input |
| `cancel` / `Cancel` | Cancel on the focused control |
| `focus` / `Focus`, `blur` / `Blur` | Gain or lose focus |
| `hover_enter` / `HoverEnter`, `hover_exit` / `HoverExit` | Pointer enters or leaves |

The first connected gamepad navigates with the D-pad or dominant left-stick axis at magnitude 0.5 or higher. South confirms and East cancels. Tab and Shift+Tab cycle focus. Arrows navigate, Enter confirms and Escape cancels. Held directions repeat after 0.4 seconds at 0.1-second intervals. Input fields use Left/Right, Home/End and Backspace/Delete for editing. Dropdown arrows move the highlight. Escape or an outside click dismisses the list. Wheel and drag scroll clipped content.


Use these calls separately inside `Status:on_start` or `Status::on_start` below. In Lua bind `local c = rve.ui.canvas(self.object)` and `local e = c:find("label")` first. Place one Rust helper at module scope and call it from the inner block with `ctx` and the handles in its signature. For values choose a slider, for options a dropdown, for focus a button and for images an image with `/ui/card.png` declared. Configure `en` before switching languages.

### `rve.ui.open(path)` / `open(path)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| path | string | required | Declared asset |

Canvas from preloaded document.

```lua
local result = rve.ui.open("ui/menu.rveui")
```


```rust
use rve_sdk::Context;

fn example(ctx: &Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.open("ui/menu.rveui");
}
```

### `rve.ui.close(c)` / `close(c)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |

Close instance.

```lua
rve.ui.close(c)
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.close(c);
}
```

### `rve.ui.canvas(object)` / `canvas_of(object)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| object | Object | required | Scene object |

Direct optional component canvas.

```lua
local result = rve.ui.canvas(self.object)
```


```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.canvas_of(ctx.object());
}
```

### `rve.ui.focused()` / `focused()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Direct optional element.

```lua
local result = rve.ui.focused()
```


```rust
use rve_sdk::Context;

fn example(ctx: &Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.focused();
}
```

### `rve.ui.pointer_over()` / `pointer_over()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Direct bool for pointer over UI.

```lua
local result = rve.ui.pointer_over()
```


```rust
use rve_sdk::Context;

fn example(ctx: &Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.pointer_over();
}
```

### `rve.ui.language()` / `language()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| None | — | — | No arguments |

Direct optional String, absent without tables.

```lua
local result = rve.ui.language()
```


```rust
use rve_sdk::Context;

fn example(ctx: &Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.language();
}
```

### `rve.ui.set_language(name)` / `set_language(name)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| name | string | required | Configured language |

Write the property. Switch to a configured language.

```lua
rve.ui.set_language("en")
```


```rust
use rve_sdk::Context;

fn example(ctx: &Context<'_>) {
    let ui = ctx.ui();
    let _result = ui.set_language("en");
}
```

### `c:find(id)` / `find(c,id)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |
| id | string | required | Document ID |

Optional element. Lua exposes `e.id`.

```lua
local result = c:find("label")
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.find(c, "label");
}
```

### `c:visible()` / `canvas_visible(c)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |

bool.

```lua
local result = c:visible()
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.canvas_visible(c);
}
```

### `c:set_visible(b)` / `set_canvas_visible(c,b)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |
| b | bool | required | true or false |

Write the property. bool.

```lua
c:set_visible(true)
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.set_canvas_visible(c, true);
}
```

### `c:layer()` / `canvas_layer(c)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |

i32.

```lua
local result = c:layer()
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.canvas_layer(c);
}
```

### `c:set_layer(n)` / `set_canvas_layer(c,n)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| c | Canvas | required | Live instance |
| n | i32 | required | Signed drawing layer |

Write the property. i32.

```lua
c:set_layer(5)
```


```rust
use rve_sdk::{Canvas, Context};

fn example(ctx: &Context<'_>, c: Canvas) {
    let ui = ctx.ui();
    let _result = ui.set_canvas_layer(c, 5);
}
```

### `e:get_text()` / `text(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

String on text or input field.

```lua
local result = e:get_text()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.text(e);
}
```

### `e:set_text(s)` / `set_text(e,s)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| s | string | required | Display text |

Write the property. String on text or input field.

```lua
e:set_text("Online")
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_text(e, "Online");
}
```

### `e:get_value()` / `value(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

Optional read, typed write.

```lua
local result = e:get_value()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.value(e);
}
```

### `e:set_value(v)` / `set_value(e,v)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| v | UiValue | required | Match widget kind |

Write the property. Optional read, typed write.

```lua
e:set_value(0.5)
```


```rust
use rve_sdk::{Context, Element, UiValue};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_value(e, UiValue::Number(0.5));
}
```

### `e:get_visible()` / `element_visible(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

bool.

```lua
local result = e:get_visible()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.element_visible(e);
}
```

### `e:set_visible(b)` / `set_element_visible(e,b)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| b | bool | required | true or false |

Write the property. bool.

```lua
e:set_visible(true)
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_element_visible(e, true);
}
```

### `e:get_interactable()` / `interactable(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

bool.

```lua
local result = e:get_interactable()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.interactable(e);
}
```

### `e:set_interactable(b)` / `set_interactable(e,b)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| b | bool | required | true or false |

Write the property. bool.

```lua
e:set_interactable(true)
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_interactable(e, true);
}
```

### `e:get_color()` / `color(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

Lua table with named r,g,b,a bytes or Rust `[u8; 4]`.

```lua
local result = e:get_color()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.color(e);
}
```

### `e:set_color(rgba)` / `set_color(e,rgba)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| rgba | RGBA | required | Four bytes |

Write the property. Lua table with named r,g,b,a bytes or Rust `[u8; 4]`.

```lua
e:set_color({r=255,g=128,b=0,a=255})
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_color(e, [255,128,0,255]);
}
```

### `e:set_image(path)` / `set_image(e,path)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| path | string | required | Declared asset |

Write the property. Declared PNG for image or normal button state.

```lua
e:set_image("/ui/card.png")
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_image(e, "/ui/card.png");
}
```

### `e:get_rect()` / `rect(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

Lua table or `UiRect`.

```lua
local result = e:get_rect()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.rect(e);
}
```

### `e:set_rect(rect)` / `set_rect(e,rect)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| rect | UiRect | required | Valid placement |

Write the property. Lua table or `UiRect`.

```lua
e:set_rect({pivot={x=0.5,y=0.5}})
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_rect(e, ui.rect(e).unwrap());
}
```

### `e:set_options(strings)` / `set_options(e,strings)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |
| strings | array | required | Dropdown labels |

Write the property. Replace dropdown labels with an array or `&[&str]`.

```lua
e:set_options({"Low","High"})
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.set_options(e, &["Low","High"]);
}
```

### `e:focus()` / `focus(e)`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| e | Element | required | Live target |

Request focus.

```lua
e:focus()
```


```rust
use rve_sdk::{Context, Element};

fn example(ctx: &Context<'_>, e: Element) {
    let ui = ctx.ui();
    let _result = ui.focus(e);
}
```

### `on_ui_event`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| event | UiEvent | required | Owner event with the fields above |
| ctx | Context | Rust only | Current callback |

Return nothing. To trace every event, add this callback to Status before returning the Lua table or inside its Rust Script implementation.

```lua
function Status:on_ui_event(event)
  if event.kind == "click" then rve.log("Click " .. event.id)
  elseif event.kind == "value_changed" then rve.log("ValueChanged " .. event.id)
  elseif event.kind == "submit" then rve.log("Submit " .. event.id)
  elseif event.kind == "cancel" then rve.log("Cancel " .. event.id)
  elseif event.kind == "focus" then rve.log("Focus " .. event.id)
  elseif event.kind == "blur" then rve.log("Blur " .. event.id)
  elseif event.kind == "hover_enter" then rve.log("HoverEnter " .. event.id)
  elseif event.kind == "hover_exit" then rve.log("HoverExit " .. event.id)
  end
end
```


```rust
use rve_sdk::{Context, Script, UiEvent, UiEventKind};

struct Status;

impl Script for Status {
    fn on_ui_event(&mut self, ctx: &mut Context<'_>, event: UiEvent) {
        let action = match event.kind {
            UiEventKind::Click => "Click",
            UiEventKind::ValueChanged => "ValueChanged",
            UiEventKind::Submit => "Submit",
            UiEventKind::Cancel => "Cancel",
            UiEventKind::Focus => "Focus",
            UiEventKind::Blur => "Blur",
            UiEventKind::HoverEnter => "HoverEnter",
            UiEventKind::HoverExit => "HoverExit",
        };
        ctx.log_info(format!("{action} {}", event.element_id));
    }
}
```


### `ctx.ui()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| ctx | Context | required | Current callback |

Borrow the UI interface. Lua exposes `rve.ui` directly.

```rust
use rve_sdk::Context;

fn example(ctx: &mut Context<'_>) {
    let _ui = ctx.ui();
}
```

### `element.canvas()`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| element | Element | required | Element handle |

Return the associated Canvas handle. This does not check liveness.

```rust
use rve_sdk::Element;

fn example(e: Element) {
    let _canvas = e.canvas();
}
```

## Examples

Use the [label document and component](rveui-format.md) and attach this script to the canvas object.

Save the Lua version as `Assets/Status.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Status`. See [Scripting](../scripting/README.md).

```lua
local Status = {}
function Status:on_start()
  rve.ui.canvas(self.object):find("label"):set_text("Online")
end
return Status
```

```rust
use rve_sdk::*;
struct Status;
impl Script for Status {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let ui = ctx.ui();
        if let Some(c) = ui.canvas_of(ctx.object()) {
            if let Ok(Some(e)) = ui.find(c, "label") {
                if let Err(err) = ui.set_text(e, "Online") { ctx.log_error(err.to_string()); }
            }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Status))
}
rve_sdk::export_scripts! { "Status" => create }
```

For the confirmation document declare only the scene asset. This script opens it once and closes it on activation.

Save the Lua version as `Assets/Confirm.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project's `Scripts/src/lib.rs`, build scripts and attach the heavy script `Confirm`. See [Scripting](../scripting/README.md).

```lua
local Confirm = {}
function Confirm:on_start()
  rve.ui.open("ui/menu.rveui")
end
function Confirm:on_ui_event(event)
  if event.id == "confirm" and event.kind == "click" then
    rve.ui.close(event.canvas)
  end
end
return Confirm
```

```rust
use rve_sdk::*;
struct Confirm;
impl Script for Confirm {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        if let Err(err) = ctx.ui().open("ui/menu.rveui") { ctx.log_error(err.to_string()); }
    }
    fn on_ui_event(&mut self, ctx: &mut Context<'_>, event: UiEvent) {
        if event.element_id == "confirm" && event.kind == UiEventKind::Click {
            if let Err(err) = ctx.ui().close(event.canvas) { ctx.log_error(err.to_string()); }
        }
    }
}
fn create(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Confirm))
}
rve_sdk::export_scripts! { "Confirm" => create }
```

## Pitfalls

Lua raises errors for invalid operations. Rust `UiError::Unavailable` means the host lacks UI support. `Rejected` covers stale handles, unsupported properties and writes outside lifecycle callbacks. `InvalidInput` covers unrepresentable values including nonfinite numbers. Check missing IDs separately from errors.

## See also

[Widgets](widgets.md) · [Document format](rveui-format.md)
