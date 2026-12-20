# Widgets and styles

Choose one kind per element. Style properties live inside that kind’s table. Colors are four integer RGBA channels from 0 to 255. White means [255,255,255,255]. Measurements use canvas units unless specified.

## Reference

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

## See also

[UI events and scripting](scripting-ui.md)
