# UI canvases and elements

Find controls, change their state and receive UI events.

## Reference

`rve.ui.open(path) → canvas` opens a UI asset. `rve.ui.close(canvas)` closes it. `rve.ui.canvas(object) → canvas?` finds an attached canvas. `rve.ui.focused() → element?`, `rve.ui.pointer_over() → boolean` inspect interaction. `rve.ui.language() → string`, `rve.ui.set_language(language)` read or select the language.

`canvas:find(id) → element?` looks up a string ID. `canvas:visible() → boolean`, `canvas:set_visible(boolean)`, `canvas:layer() → integer`, `canvas:set_layer(integer)` control display. Keep original handle tables. Closed canvases, stale handles and operations incompatible with a control can raise errors.

- `element.id` is a string. `element:get_text() → string`, `element:set_text(text)`, `element:set_image(path)`, `element:set_options(strings)` change content. Supply a dense list of strings for dropdowns.
- `element:get_value() → value?`, `element:set_value(value)` use the widget's type (finite number, boolean, text or one-based dropdown index). `element:focus()` requests focus.
- `element:get_visible() → boolean`, `element:set_visible(boolean)`, `element:get_interactable() → boolean`, `element:set_interactable(boolean)` control visibility and input.
- `element:get_color() → color`, `element:set_color(color)` use `{r=255,g=255,b=255,a=255}` with integer channels 0–255. `element:get_rect() → rect`, `element:set_rect(fields)` use `anchor_min`, `anchor_max`, `pivot`, `offset_min`, `offset_max`, each a table with numeric `x`, `y`.

`on_ui_event(event)` receives `canvas`, `element`, `id`, `value` (possibly nil) and `kind` of `click`, `value_changed`, `submit`, `cancel`, `focus`, `blur`, `hover_enter`, `hover_exit`.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
