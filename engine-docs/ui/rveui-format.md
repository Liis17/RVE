# UI documents and layout

Save each canvas as a UTF-8 `.rveui` TOML document under `Assets`. Declare the document in the scene asset list so scripts can open it.

## Concepts

All three top-level sections are optional. The asset and element lists start empty. Unknown fields, invalid values, duplicate IDs or assets, missing references and parent cycles reject the document.

## Reference

### Canvas

| `[canvas]` field | Type | Default | Meaning |
|---|---|---|---|
| `layer` | i32 | 0 | Signed 32-bit drawing order, higher in front |
| `scale_mode` | string | `"constant"` | `constant` uses `scale` pixels per unit. `screen` blends screen/reference ratios |
| `scale` | number | 1 | Positive finite factor |
| `reference_resolution` | number[2] | [1920,1080] | Two positive finite dimensions |
| `match` | number | 0.5 | 0–1. Width ratio raised to 1−match times height ratio raised to match. 0 matches width, 1 height |
| `default_focus` | string | absent | Existing element ID to focus initially |


### `[[assets]]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| path | string | required | Unique virtual PNG, TTF or OTF path |

### `[[elements]]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| id | string | required | Unique 1–64 character ID |
| parent | string | absent | Existing parent ID or root if absent |
| visible | bool | true | Show subtree |
| interactable | bool | true | Enable interaction |
| rect | table | stretch | Placement |
| nav | table | empty | Explicit focus links |
| kind table | table | required | Exactly one named widget or group from [Widgets](widgets.md) |

### `[elements.nav]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| up, down, left, right | string | absent | Existing target ID other than self |

### `[elements.rect]`

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| anchor_min | number[2] | [0,0] | Lower fractions 0–1 |
| anchor_max | number[2] | [1,1] | Upper fractions 0–1 |
| pivot | number[2] | [0.5,0.5] | Position reference 0–1 |
| offset_min, offset_max | number[2] | [0,0] | Finite canvas offsets |


Each `[[assets]]` has one required `path`. Declare every referenced PNG image and TTF or OTF font here using virtual paths such as `"/ui/title.ttf"`. Refer to the same path in the widget. Asset type must match its use. Omit `font` for the built-in font.

Each `[[elements]]` requires a unique `id` of 1–64 ASCII letters, digits, underscores or hyphens and exactly one [widget](widgets.md) or layout group table. Optional `parent` names another element, otherwise the element is a canvas root. `visible` and `interactable` default true. Hidden parents hide their descendants. Optional `nav` fields `up`, `down`, `left`, `right` specify other existing IDs for directional navigation. Self-links are invalid.

`rect` uses finite x,y pairs with the origin at top left. Each edge equals its parent origin plus the corresponding fraction of parent size plus the offset in canvas units. `anchor_min` defaults to [0,0], `anchor_max` to [1,1], `offset_min` and `offset_max` to [0,0]. Anchors lie in 0–1 with minimum ≤ maximum. For coincident anchors the maximum offset must be at least the minimum. `pivot` defaults to [0.5,0.5] in 0–1 and sets the reference point for position editing. Changing pivot alone preserves the edges.

### Groups

- `grid` places children in cells. `cell_size` defaults to [100,100] and must be positive. `spacing` defaults to [0,0], `padding` to 0, both nonnegative. `columns` is a positive integer, default 1. `start_corner` is `top_left` (default), `top_right`, `bottom_left` or `bottom_right`.
- `horizontal` and `vertical` stack visible children in document order. Nonnegative `spacing` and `padding` default to 0. `child_align` on the cross axis accepts `start` (default), `center`, `end` or `stretch`. `expand` defaults false. Enable it to distribute available space along the stack.

## Examples

Save this as `Assets/ui/menu.rveui` for a full-canvas label.

```toml
[[elements]]
id = "label"
text = { string = "Ready" }
```

Add these entries to the scene for an automatically opened canvas. For [script opening](scripting-ui.md), include only the asset entry and attach the script to an existing object.

```toml
[[assets]]
path = "/ui/menu.rveui"

[[objects]]
id = "menu"
[objects.ui_canvas]
document = "/ui/menu.rveui"
```

For a centered confirmation button replace the document with this version. Its label stretches over the parent.

```toml
[canvas]
scale_mode = "screen"
default_focus = "confirm"

[[elements]]
id = "confirm"
rect = { anchor_min = [0.5,0.5], anchor_max = [0.5,0.5], offset_min = [-100,-24], offset_max = [100,24] }
button = { tint = { normal = [32,64,96,255], hover = [48,96,144,255] } }

[[elements]]
id = "label"
parent = "confirm"
text = { string = "Continue", h_align = "center", v_align = "middle" }
```

## Pitfalls

Place canvas settings under `[canvas]`. A table following `[[elements]]` needs the `elements.` prefix to belong to that element. Avoid opening the same document twice unless you want separate instances.

## See also

[Widget and group tables](widgets.md) · [Canvas scripts](scripting-ui.md)
