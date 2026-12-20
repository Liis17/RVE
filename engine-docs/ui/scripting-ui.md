# Scripting UI

Use `rve.ui` in Lua and `ctx.ui() -> Ui<'_>` in Rust. A `Canvas` handle identifies an instance. An `Element` belongs to that instance, available in Rust through `element.canvas()`.

## Concepts

The scene loads declared documents. A component canvas belongs to its object. Opening a document creates another canvas owned by the caller’s object. Despawning the owner closes its canvases. Within a callback, reads see pending edits and closing immediately invalidates handles. A failed callback rolls back UI changes.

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

## Examples

Use the [label document and component](rveui-format.md) and attach this script to the canvas object.

Save the Lua version as `Assets/Status.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Status`. See [Scripting](../scripting/README.md).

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

Save the Lua version as `Assets/Confirm.lua` and attach it as a lite script to one active scene object. Alternatively use the generated Rust project’s `Scripts/src/lib.rs`, build scripts and attach the heavy script `Confirm`. See [Scripting](../scripting/README.md).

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
