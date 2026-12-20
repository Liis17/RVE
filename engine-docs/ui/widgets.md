# Widgets and styles

Choose one kind per element. Style properties live inside that kind's table. Colors are four integer RGBA channels from 0 to 255. White means [255,255,255,255]. Measurements use canvas units unless specified.

## Concepts

Use each example as `Assets/ui/menu.rveui`. Supply `Assets/ui/card.png` for image examples. Invalid properties reject the document.

### Visual elements

- `panel` has `color` (white), nonnegative `corner_radius` and `border_width` (both 0), and `border_color` ([0,0,0,255]).
- `image` requires a declared PNG `path`. `tint` defaults white and `preserve_aspect` false. Optional `slice` gives four nonnegative source pixel margins in left, top, right, bottom order for nine-slice scaling.
- `text` has `string` (empty), optional `key`, `h_align` (`left` by default, `center`, `right`), `v_align` (`top` by default, `middle`, `bottom`), and `wrap` (false). Text, input fields and dropdowns all accept optional `font`, positive `size` (16) and `color` (white).
- `progress_bar` has `value` (0, range 0–1), `direction` (`horizontal` by default or `vertical`), `background_color` ([64,64,64,255]) and `fill_color` ([80,160,255,255]).

### Interactive elements

- `button` accepts `tint` and `image` tables of optional colors and PNG paths respectively. State priority is `disabled`, `pressed`, `hover`, `focused`. Missing state values fall back to `normal`, then white or no image. Add a child text element for a caption.
- `toggle` uses `is_on` (false), optional `checkmark_image` and `checkmark_color` (white).
- `slider` has `min` (0), `max` (1), `value` (0 within the inclusive range), `whole_numbers` (false), `direction` as for progress bars, positive `handle_size` (12), `track_color` ([64,64,64,255]), `fill_color` ([80,160,255,255]) and `handle_color` (white). Minimum must be below maximum.
- `input_field` has `text` and `placeholder` (empty), optional `placeholder_key`, `placeholder_color` ([160,160,160,255]), optional positive `max_length` in grapheme clusters and `content`. `standard` (default) accepts ordinary text. `password` masks the display but scripts read the actual text. `integer` allows ASCII digits with an optional leading minus. `decimal` also allows one decimal point. Initial text must fit. Validate completed numbers on submit because partial input such as a minus sign is allowed.
- `scroll_view` clips exactly one direct content child. Place multiple items inside that child. `horizontal` defaults false, `vertical` true and positive wheel `sensitivity` 40.
- `dropdown` uses `options` (array of strings, empty), or `option_keys` (array of string keys, empty). Optional `selected` is a zero-based index within the list. Positive `popup_height` defaults to 200 and `background_color` to [40,40,40,255].

String keys must be nonblank. Use a key or the corresponding literal, never both nonempty. Lookup tries the current language, the default language and then the key itself. Configure string tables in [Project settings](../project/README.md).

## Reference

### panel

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| color | RGBA | white | Background |
| corner_radius | number | 0 | Nonnegative rounding |
| border_width | number | 0 | Nonnegative stroke |
| border_color | RGBA | [0,0,0,255] | Outline |


```toml
[[elements]]
id = "control"
panel = {  }
```


```toml
[[elements]]
id = "control"
panel = { corner_radius = 8, border_width = 2 }
```

### image

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| path | string | required | Declared PNG |
| tint | RGBA | white | Image multiplier |
| slice | number[4] | absent | Nonnegative left/top/right/bottom pixels |
| preserve_aspect | bool | false | Keep proportions |


```toml
[[assets]]
path = "/ui/card.png"

[[elements]]
id = "control"
image = { path = "/ui/card.png" }
```


```toml
[[assets]]
path = "/ui/card.png"

[[elements]]
id = "control"
image = { path = "/ui/card.png", preserve_aspect = true }
```

### text

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| font | string | built-in | Declared font |
| size | number | 16 | Positive font size |
| color | RGBA | white | Text |
| string | string | empty | Caption |
| key | string | absent | Nonblank localization key |
| h_align | string | left | left, center or right |
| v_align | string | top | top, middle or bottom |
| wrap | bool | false | Wrap lines |


```toml
[[elements]]
id = "control"
text = {  }
```


```toml
[[elements]]
id = "control"
text = { string = "Paused", size = 32 }
```

### button

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| tint.normal | RGBA | white | State tint |
| image.normal | string | absent | Declared PNG |
| tint.hover | RGBA | normal | State tint |
| image.hover | string | normal | Declared PNG |
| tint.pressed | RGBA | normal | State tint |
| image.pressed | string | normal | Declared PNG |
| tint.disabled | RGBA | normal | State tint |
| image.disabled | string | normal | Declared PNG |
| tint.focused | RGBA | normal | State tint |
| image.focused | string | normal | Declared PNG |


```toml
[[elements]]
id = "control"
button = {  }
```


```toml
[[elements]]
id = "control"
button = { tint = { normal = [32,80,128,255], pressed = [12,40,64,255] } }
```

### toggle

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| is_on | bool | false | Initially checked |
| checkmark_color | RGBA | white | Mark tint |
| checkmark_image | string | absent | Declared PNG |


```toml
[[elements]]
id = "control"
toggle = {  }
```


```toml
[[elements]]
id = "control"
toggle = { is_on = true }
```

### slider

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| direction | string | horizontal | horizontal or vertical |
| fill_color | RGBA | [80,160,255,255] | Filled portion |
| min | number | 0 | Below max |
| max | number | 1 | Above min |
| value | number | 0 | min through max |
| whole_numbers | bool | false | Round to integers |
| handle_size | number | 12 | Positive extent |
| track_color | RGBA | [64,64,64,255] | Track |
| handle_color | RGBA | white | Handle |


```toml
[[elements]]
id = "control"
slider = {  }
```


```toml
[[elements]]
id = "control"
slider = { max = 10, whole_numbers = true, value = 7 }
```

### progress_bar

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| direction | string | horizontal | horizontal or vertical |
| fill_color | RGBA | [80,160,255,255] | Filled portion |
| value | number | 0 | 0–1 fraction |
| background_color | RGBA | [64,64,64,255] | Track |


```toml
[[elements]]
id = "control"
progress_bar = {  }
```


```toml
[[elements]]
id = "control"
progress_bar = { value = 0.6, direction = "vertical" }
```

### input_field

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| font | string | built-in | Declared font |
| size | number | 16 | Positive font size |
| color | RGBA | white | Text |
| text | string | empty | Must fit content and length |
| placeholder | string | empty | Hint |
| placeholder_key | string | absent | Nonblank hint key |
| max_length | integer | absent | Positive grapheme count |
| content | string | standard | standard, password, decimal or integer |
| placeholder_color | RGBA | [160,160,160,255] | Hint |


```toml
[[elements]]
id = "control"
input_field = {  }
```


```toml
[[elements]]
id = "control"
input_field = { placeholder = "PIN", content = "password", max_length = 6 }
```

### scroll_view

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| horizontal | bool | false | Scroll horizontally |
| vertical | bool | true | Scroll vertically |
| sensitivity | number | 40 | Positive wheel step |


```toml
[[elements]]
id = "control"
scroll_view = {  }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```


```toml
[[elements]]
id = "control"
scroll_view = { sensitivity = 64 }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```

### dropdown

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| font | string | built-in | Declared font |
| size | number | 16 | Positive font size |
| color | RGBA | white | Text |
| options | string[] | [] | Labels |
| option_keys | string[] | [] | Nonblank keys |
| selected | integer | absent | Zero-based option index |
| popup_height | number | 200 | Positive height |
| background_color | RGBA | [40,40,40,255] | List background |


```toml
[[elements]]
id = "control"
dropdown = {  }
```


```toml
[[elements]]
id = "control"
dropdown = { options = ["Low","High"], selected = 1 }
```

### grid

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| cell_size | number[2] | [100,100] | Positive dimensions |
| spacing | number[2] | [0,0] | Nonnegative gaps |
| padding | number | 0 | Nonnegative inset |
| columns | integer | 1 | Positive u32 |
| start_corner | string | top_left | top_left, top_right, bottom_left or bottom_right |


```toml
[[elements]]
id = "control"
grid = {  }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```


```toml
[[elements]]
id = "control"
grid = { columns = 2, spacing = [4,4] }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```

### horizontal

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| spacing | number | 0 | Nonnegative gap |
| padding | number | 0 | Nonnegative inset |
| child_align | string | start | start, center, end or stretch |
| expand | bool | false | Share available space |


```toml
[[elements]]
id = "control"
horizontal = {  }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```


```toml
[[elements]]
id = "control"
horizontal = { spacing = 8, child_align = "center" }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```

### vertical

| Name | Type | Default | Limits and meaning |
|---|---|---|---|
| spacing | number | 0 | Nonnegative gap |
| padding | number | 0 | Nonnegative inset |
| child_align | string | start | start, center, end or stretch |
| expand | bool | false | Share available space |


```toml
[[elements]]
id = "control"
vertical = {  }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```


```toml
[[elements]]
id = "control"
vertical = { padding = 12, expand = true }
[[elements]]
id = "content"
parent = "control"
rect = { offset_max = [0,120] }
text = { string = "Inventory" }
```

## Examples

Use either document as `Assets/ui/menu.rveui` with the [scene setup](rveui-format.md). This bar fills three quarters of the canvas width.

```toml
[[elements]]
id = "health"
progress_bar = { value = 0.75, fill_color = [20,180,90,255] }
```

For a settings panel, supply `Assets/ui/card.png` and `Assets/ui/body.ttf`.

```toml
[[assets]]
path = "/ui/card.png"
[[assets]]
path = "/ui/body.ttf"

[[elements]]
id = "card"
image = { path = "/ui/card.png", slice = [8,8,8,8] }

[[elements]]
id = "rows"
parent = "card"
grid = { cell_size = [260,36], padding = 16, spacing = [0,8] }

[[elements]]
id = "name"
parent = "rows"
input_field = { placeholder = "Player", max_length = 24, font = "/ui/body.ttf" }

[[elements]]
id = "volume"
parent = "rows"
slider = { max = 100, value = 70, whole_numbers = true }

[[elements]]
id = "quality"
parent = "rows"
dropdown = { options = ["Low","High"], selected = 1 }
```

## Pitfalls

Use one content root per scroll view. Password masking leaves the stored text readable.

## See also

[UI scripting](scripting-ui.md)
