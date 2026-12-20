# UI canvases and elements

Find controls, change their state and receive UI events.

## Concepts

A canvas owns its elements. Use a component canvas for scene UI or open an asset for a temporary menu. For the examples, add a label `label`, button `go`, slider `volume` and dropdown `mode` to the attached canvas.

Each Lua block is a standalone lite script. Save one as `Assets/scripts/ui.lua` and [attach it](lifecycle.md) to an object with the component being exercised. Replace asset paths and configured names with your project values.

`rve.ui.open(path) → canvas` opens a UI asset. `rve.ui.close(canvas)` closes it. `rve.ui.canvas(object) → canvas?` finds an attached canvas. `rve.ui.focused() → element?`, `rve.ui.pointer_over() → boolean` inspect interaction. `rve.ui.language() → string?`, `rve.ui.set_language(language)` read or select the language.

`canvas:find(id) → element?` looks up a string ID. `canvas:visible() → boolean`, `canvas:set_visible(boolean)`, `canvas:layer() → integer`, `canvas:set_layer(integer)` control display. Keep original handle tables. Closed canvases, stale handles and operations incompatible with a control can raise errors.

- `element.id` is a string. `element:get_text() → string`, `element:set_text(text)`, `element:set_image(path)`, `element:set_options(strings)` change content. Supply a dense list of strings for dropdowns.
- `element:get_value() → value?`, `element:set_value(value)` use the widget's type (finite number, boolean, text or one-based dropdown index). `element:focus()` requests focus.
- `element:get_visible() → boolean`, `element:set_visible(boolean)`, `element:get_interactable() → boolean`, `element:set_interactable(boolean)` control visibility and input.
- `element:get_color() → color`, `element:set_color(color)` use `{r=255,g=255,b=255,a=255}` with integer channels 0–255. `element:get_rect() → rect`, `element:set_rect(fields)` use `anchor_min`, `anchor_max`, `pivot`, `offset_min`, `offset_max`, each a table with numeric `x`, `y`.

`on_ui_event(event)` receives `canvas`, `element`, `id`, `value` (possibly nil) and `kind` of `click`, `value_changed`, `submit`, `cancel`, `focus`, `blur`, `hover_enter`, `hover_exit`.

| Field | Type | Default on patch | Meaning |
|---|---|---|---|
| anchor_min, anchor_max | x,y pair | Current | Lower and upper anchor coordinates |
| pivot | x,y pair | Current | Layout pivot |
| offset_min, offset_max | x,y pair | Current | Offsets from the two anchors |
| r, g, b, a | integer | Required for a color | Red, green, blue and opacity, each 0–255 |

## Reference

### rve.ui.open

`rve.ui.open(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| path | string | Required | .rveui asset |

Returns a new canvas handle. Missing assets or invalid handles raise errors.

```lua
local S = {}
function S:on_start()
  self.menu = rve.ui.open("ui/menu.rveui")
end
return S
```

### rve.ui.close

`rve.ui.close(canvas)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| canvas | canvas | Required | Live handle |

Requests closure and returns nothing. Missing assets or invalid handles raise errors.

```lua
local S = {}
function S:on_start()
  local menu = rve.ui.open("ui/menu.rveui")
  rve.ui.close(menu)
end
return S
```

### rve.ui.canvas

`rve.ui.canvas(object)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| object | object | Required | Scene object |

Returns the attached canvas or nil if absent. Missing assets or invalid handles raise errors.

```lua
local S = {}
function S:on_start()
  local c = rve.ui.canvas(self.object)
  if c then rve.log(c:visible()) end
end
return S
```

### rve.ui.focused

`rve.ui.focused()`

No parameters.

Returns the focused element or nil when focus is empty. No canvas argument is needed.

```lua
local S = {}
function S:on_start()
  local e = rve.ui.focused()
  if e then rve.log(e.id) end
end
return S
```

### rve.ui.pointer_over

`rve.ui.pointer_over()`

No parameters.

Returns whether the pointer is over UI. No canvas argument is needed.

```lua
local S = {}
function S:on_start()
  rve.log(rve.ui.pointer_over())
end
return S
```

### rve.ui.language

`rve.ui.language()`

No parameters.

Returns the current language string or nil if no language is active. No canvas argument is needed.

```lua
local S = {}
function S:on_start()
  rve.log(rve.ui.language())
end
return S
```

### rve.ui.set_language

`rve.ui.set_language(language)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| language | string | Required | Configured language code |

Selects a language and returns nothing. Unavailable translations can raise an error. No canvas argument is needed.

```lua
local S = {}
function S:on_start()
  rve.ui.set_language("ru")
end
return S
```

### canvas:find

`canvas:find(id)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| id | string | Required | Element ID |

Returns the matching element or nil for an unknown ID. Closed handles or invalid arguments raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local e = canvas:find("label")
  if e then rve.log(e.id) end
end
return S
```

### canvas:visible

`canvas:visible()`

No parameters.

Returns the canvas visibility flag. Closed handles or invalid arguments raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  rve.log(canvas:visible())
end
return S
```

### canvas:set_visible

`canvas:set_visible(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Changes canvas visibility and returns nothing. Closed handles or invalid arguments raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  canvas:set_visible(true)
end
return S
```

### canvas:layer

`canvas:layer()`

No parameters.

Returns the integer drawing layer. Closed handles or invalid arguments raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  rve.log(canvas:layer())
end
return S
```

### canvas:set_layer

`canvas:set_layer(layer)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| layer | integer | Required | Signed 32-bit |

Changes the drawing layer and returns nothing. Closed handles or invalid arguments raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  canvas:set_layer(5)
end
return S
```

### element:get_text

`element:get_text()`

No parameters.

Returns the text string. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("label"))
  rve.log(element:get_text())
end
return S
```

### element:set_text

`element:set_text(text)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| text | string | Required | Display text |

Replaces text. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("label"))
  element:set_text("Hello")
end
return S
```

### element:set_image

`element:set_image(image)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| image | string | Required | Image asset path |

Assigns an image. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:set_image("/ui/icon.png")
end
return S
```

### element:set_options

`element:set_options(strings)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| strings | string[] | Required | Dense dropdown choices |

Replaces dropdown choices. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("mode"))
  element:set_options({"Low","High"})
end
return S
```

### element:get_value

`element:get_value()`

No parameters.

Returns the typed value or nil for a control without a value. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("volume"))
  rve.log(element:get_value())
end
return S
```

### element:set_value

`element:set_value(value)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| value | widget value | Required | Boolean, finite number, text or one-based index |

Selects or updates a value. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("mode"))
  element:set_value(2)
end
return S
```

### element:focus

`element:focus()`

No parameters.

Requests keyboard focus. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:focus()
end
return S
```

### element:get_visible

`element:get_visible()`

No parameters.

Returns the visibility flag. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  rve.log(element:get_visible())
end
return S
```

### element:set_visible

`element:set_visible(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Updates visibility. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:set_visible(true)
end
return S
```

### element:get_interactable

`element:get_interactable()`

No parameters.

Returns the interaction flag. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  rve.log(element:get_interactable())
end
return S
```

### element:set_interactable

`element:set_interactable(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| enabled | boolean | Required | true or false |

Updates interaction. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:set_interactable(false)
end
return S
```

### element:get_color

`element:get_color()`

No parameters.

Returns the RGBA byte table. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  local color = element:get_color()
  rve.log(color.r,color.g,color.b,color.a)
end
return S
```

### element:set_color

`element:set_color(color)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| color | table | Required | r, g, b, a integers 0–255 |

Updates the tint. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:set_color({r=255,g=192,b=64,a=255})
end
return S
```

### element:get_rect

`element:get_rect()`

No parameters.

Returns the layout table. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  local rect = element:get_rect()
  rve.log(rect.anchor_min.x,rect.anchor_max.y,rect.pivot.x)
end
return S
```

### element:set_rect

`element:set_rect(fields)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| fields | table | Required | Rect pairs listed above |

Updates the layout. Returns nothing. Stale handles or incompatible controls can raise errors.

```lua
local S = {}
function S:on_start()
  local canvas = assert(rve.ui.canvas(self.object))
  local element = assert(canvas:find("go"))
  element:set_rect({pivot={x=0.5,y=0.5},offset_min={x=0,y=0},offset_max={x=100,y=40}})
end
return S
```

### on_ui_event

`S:on_ui_event(event)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| event | table | Required | UI event described above |

Receives the originating handles, ID, kind and optional value. Return values are ignored.

```lua
local S = {}
function S:on_ui_event(event)
  rve.log(event.id,event.kind,event.value,event.canvas,event.element.id)
end
return S
```

## Examples

Save as `Assets/scripts/ui1.lua` and attach [as a lite script](lifecycle.md). Inspect language.

```lua
local S = {}
function S:on_start()
  rve.log(rve.ui.language())
end
return S
```

Save as `Assets/scripts/ui2.lua` and attach [as a lite script](lifecycle.md). Attach to a canvas with a button named start.

```lua
local S = {}
function S:on_ui_event(e)
  if e.id == "start" and e.kind == "click" then
    e.element:set_interactable(false)
    rve.broadcast("start_game",true)
  end
end
return S
```

For Rust, use the Probe project from the [Rust SDK guide](../rust/README.md) and replace its script implementation in `Scripts/src/lib.rs`.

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

## Pitfalls

A missing ID returns nil. The examples use `assert` to flag a misconfigured canvas. Discard element handles when their canvas closes. A queued event can still carry the original ID after closure, so use event.id before attempting a live lookup. Dropdown indices start at one.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
