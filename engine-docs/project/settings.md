# Project settings

Save UTF-8 TOML as `project.rveproject` in the project root. Put root keys before tables. Unknown keys and invalid values can prevent startup (exit 2).

## Concepts

Use strings for identifiers and paths. Unless marked required, optional paths and identifiers default to absent. Integer ranges below use u16 (0–65535), u32 (0–4294967295) and u64 (0–18446744073709551615), subject to TOML's signed integer range. Use finite numbers for floating-point settings.

## Reference

The first pair shows complete manifests. For each subsequent pair, replace the corresponding section in a working manifest. The first block uses minimal settings and the second shows an override. Supply the referenced files and substitute your assigned Steam and DLSS IDs.

### `Root keys`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `id` | string | required | Stable ID, 1–64 ASCII letters, digits, _ or - |
| `name` | string | required | Nonblank display name |
| `version` | string | required | Nonblank game version |
| `developer` | string | absent | Publisher, ≤64 characters without controls |
| `heavy_scripts` | string | absent | Nonempty relative Rust crate directory with Cargo.toml |
| `start_scene` | string | first enabled | Must match an enabled scene path |
| `scenes` | table array | required | At least one enabled scene |

```toml
id = "orbit"
name = "Orbit"
version = "1"
[[scenes]]
path = "/scenes/main.rvescene"
```

```toml
id = "orbit"
name = "Orbit"
version = "1.2"
developer = "Sun Studio"
heavy_scripts = "Scripts"
start_scene = "/scenes/main.rvescene"
[[scenes]]
path = "/scenes/main.rvescene"
```

### `[[scenes]]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `path` | string | required | Unique virtual .rvescene file |
| `enabled` | bool | true | Include in build and allow as start scene |

```toml
[[scenes]]
path = "/scenes/main.rvescene"
```

```toml
[[scenes]]
path = "/scenes/main.rvescene"
[[scenes]]
path = "/scenes/test.rvescene"
enabled = false
```

### `[requirements]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `min_ram_mb` | u64 | 0 | Minimum RAM in MB |
| `min_cpu_threads` | u32 | 0 | Minimum thread count. Unmet requirements can return 3 |

```toml
[requirements]
min_ram_mb = 0
```

```toml
[requirements]
min_ram_mb = 4096
min_cpu_threads = 4
```

### `[window]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `fullscreen_hotkey` | bool | true | F11 toggles borderless fullscreen |
| `screenshot_hotkey` | bool | true | F12 captures PNG in user data |

```toml
[window]
fullscreen_hotkey = true
```

```toml
[window]
fullscreen_hotkey = false
screenshot_hotkey = false
```

### `[runtime]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `background_tick_hz` | u32 | 30 | Background update rate, must exceed zero |
| `fsr_library` | string | absent | Project-relative Windows loader with amd_fidelityfx_upscaler_vk.dll alongside |
| `dlss_library` | string | absent | Project-relative nvngx_dlss.dll, requires a DLSS-enabled SDK and exactly one ID |
| `dlss_project_id` | string | absent | Hex GUID 8-4-4-4-12, requires DLL and `dlss_engine_version` |
| `dlss_application_id` | u64 | absent | Positive application ID, requires DLL |
| `dlss_engine_version` | string | absent | Required with `dlss_project_id`; nonblank ≤64 bytes without NUL |

```toml
[runtime]
background_tick_hz = 30
```

```toml
[runtime]
background_tick_hz = 15
dlss_library = "Plugins/nvngx_dlss.dll"
dlss_application_id = 12345
```

### `[tags]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `names` | string array | empty | Unique tags following the root ID pattern |

```toml
[tags]
names = []
```

```toml
[tags]
names = ["Player", "Enemy"]
```

### `[layers]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `names` | string array | built-ins | ≤32 slots, unique ID-style names or empty gaps. Slots 0 and 1 normalize to Default and UI |

```toml
[layers]
names = ["Default", "UI"]
```

```toml
[layers]
names = ["Default", "UI", "", "Ships"]
```

### `[steam]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `app_id` | u32 | required | Positive Steam application ID. Omit section to disable |

```toml
[steam]
app_id = 480
```

```toml
[steam]
app_id = 480
[network]
enabled = true
```

### `[save]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `version` | u32 | 0 | Schema number, unversioned saves start at zero |
| `migration` | string | absent | Virtual .lua file defining migrate(from_version, values) |

```toml
[save]
version = 0
```

```toml
[save]
version = 2
migration = "/scripts/migrate.lua"
```

### `[localization]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `default_language` | string | required | Startup and fallback code present in tables |
| `tables` | map | required | Nonempty mapping of 1–32 ASCII letters, digits, _ or - to distinct virtual string tables. Omit localization to display keys |

```toml
[localization]
default_language = "en"
tables = { en = "/locales/en.toml" }
```

```toml
[localization]
default_language = "en"
[localization.tables]
en = "/locales/en.toml"
pt-BR = "/locales/pt.toml"
```

### `[physics]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `gravity` | float[3] | [0, -9.81, 0] | Finite world acceleration components |
| `fixed_hz` | integer | 60 | 1–1000 simulation steps per second |
| `max_substeps` | integer | 8 | 1–64 steps per update |

```toml
[physics]
fixed_hz = 60
```

```toml
[physics]
gravity = [0.0, -3.7, 0.0]
fixed_hz = 120
max_substeps = 12
```

### `[physics.collision_matrix]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `masks` | u32 array | all bits set | Exactly 32 rows. Bit j in row i selects layer j. Second example isolates layer 2 |

```toml
[physics.collision_matrix]
masks = [4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295, 4294967295]
```

```toml
[physics.collision_matrix]
masks = [4294967291, 4294967291, 4, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291, 4294967291]
```

### `[audio]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `mono_output` | bool | false | Mix to mono |
| `spatializer` | string | hrtf | hrtf for headphones or panning for speakers |
| `acoustic_group_margin` | float | automatic | 0–1000 metres for grouping |
| `steam_audio_windows` | string | absent | Project-relative probe baking library for Windows |
| `steam_audio_macos` | string | absent | Project-relative probe baking library for macOS |

```toml
[audio]
mono_output = false
```

```toml
[audio]
spatializer = "panning"
acoustic_group_margin = 2.0
steam_audio_windows = "Plugins/phonon.dll"
steam_audio_macos = "Plugins/libphonon.dylib"
```

### `[network]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `enabled` | bool | false | Allow network sessions |
| `port` | u16 | 7777 | 1–65535 listening port |
| `max_clients` | u32 | 8 | 1–64 clients |
| `tick_hz` | u32 | 30 | 1–240 network ticks per second |
| `timeout_ms` | u32 | 10000 | 1000–120000 milliseconds |
| `position_step` | float | 0.01 | 0.00001–1 metre. Match both peers. See [protocol 4 encoding and storage precision](../networking/replication.md#position-encoding-in-protocol-4) |
| `interest_radius` | float | 0 | Nonnegative, zero disables distance filtering |

```toml
[network]
enabled = true
```

```toml
[network]
enabled = true
port = 9000
max_clients = 16
tick_hz = 60
timeout_ms = 15000
position_step = 0.005
interest_radius = 80.0
```

### `[input]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `default_context` | string | absent | Must select an existing context when contexts exist, otherwise omit |
| `contexts` | map | empty | Up to 32 named contexts of ≤128 actions each |
| `gamepad` | table | below | Analog filtering |

```toml
[input]
contexts = {}
```

```toml
[input]
default_context = "game"
[input.contexts.game.Jump]
kind = "button"
inputs = ["Space"]
```

### `[input.gamepad]`

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `stick_deadzone` | float | 0.15 | Stick dead zone, ≥0 and <1 |
| `trigger_threshold` | float | 0.5 | Trigger activation, strictly between 0 and 1 |

```toml
[input.gamepad]
stick_deadzone = 0.15
```

```toml
[input.gamepad]
stick_deadzone = 0.2
trigger_threshold = 0.65
```

### `[input.contexts.CONTEXT.ACTION]`

Define up to 32 contexts and 128 actions per context with `[input.contexts.CONTEXT.ACTION]`. Both names match `[A-Za-z0-9_]{1,64}`. Required `kind` selects the remaining keys. Each digital slot defaults to an empty array of up to 16 binding names. Do not repeat a binding in a slot. An action shared across contexts must keep the same kind. See [Input](../input/README.md) for names.

- `"button"` uses `inputs`.
- `"axis"` uses `negative` and `positive`.
- `"vector2"` uses `up`, `down`, `left`, `right`.
- Axis analog names include `MouseX`, `MouseY`, `WheelX`, `WheelY` and gamepad axes such as `Gamepad.LeftX`. Vector analog names include `MouseDelta`, `Wheel`, `Gamepad.LeftStick` and `Gamepad.RightStick`. Axis and vector actions accept an optional `analog` binding string and finite `scale` multiplier, default 1.0.

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `kind` | string | required | button, axis or vector2, consistent across contexts |
| `inputs` | string array | empty | Button bindings |
| `negative, positive` | string arrays | empty | Axis directions |
| `up, down, left, right` | string arrays | empty | Vector directions |
| `analog` | string | absent | Compatible axis or vector binding |
| `scale` | float | 1.0 | Finite axis or vector multiplier |

```toml
[input]
default_context = "game"
[input.contexts.game.Jump]
kind = "button"
inputs = ["Space"]
```

```toml
[input]
default_context = "game"
[input.contexts.game.Look]
kind = "vector2"
analog = "MouseDelta"
scale = 0.5
[input.contexts.game.Zoom]
kind = "axis"
analog = "WheelY"
```

### `[splash]`

See [Startup](startup.md) for playback and timing. Append one sequence to the manifest after supplying the media.

| Key | Type | Default | Meaning and validation (invalid values reject the file) |
|---|---|---|---|
| `enabled` | bool | false | Play when items exist |
| `skip` | string | all | all skips remaining items, one advances, none prevents skipping |
| `preload_scene` | bool | false | Load in background during playback |
| `show_in_start_scene` | bool | false | Preview in editor Play for start scene |
| `items` | table array | empty | ≤32 ordered items, validated even when disabled |

### `[[splash.items]]`

Use virtual paths, RGB and position arrays of floats, float angles, scale and times, string effects and a boolean mute flag. Invalid items reject the manifest.

| Key | Values and default |
|---|---|
| `path` | Required virtual PNG image or MP4, M4V or MOV video path. |
| `background` | Three RGB numbers in 0–1, default black `[0.0, 0.0, 0.0]`. |
| `scale` | Screen-fit multiplier, greater than 0 through 10, default 1.0. |
| `position` | Offset of the item centre from the window centre in half-window units, each −1 to 1, Y down: ±1 puts the centre on the window edge, so `0.5` moves it by a quarter of the window. Default `[0.0, 0.0]`. |
| `rotation` | Finite degrees, default 0.0. |
| `appear`, `exit` | Each accepts `"none"`, `"fade"` (default) or `"zoom"` (80% to full size on entry, reversed on exit). |
| `appear_seconds`, `duration_seconds`, `exit_seconds` | Each 0–60 seconds, defaults 0.5, 2.0 and 0.5. Images use their sum. Video uses its own length with transitions overlaid. |
| `mute` | Boolean, default false. Mutes video audio. |



```toml
[splash]
enabled = true
[[splash.items]]
path = "/ui/logo.png"
```

```toml
[splash]
enabled = true
skip = "one"
preload_scene = true
show_in_start_scene = true
[[splash.items]]
path = "/ui/logo.png"
background = [0.1, 0.1, 0.1]
position = [0.0, -0.1]
rotation = 0.0
appear_seconds = 0.3
exit = "fade"
scale = 0.5
appear = "zoom"
duration_seconds = 1.0
[[splash.items]]
path = "/ui/intro.mp4"
mute = true
exit_seconds = 1.0
```

## Examples

For a Lua-only project containing `Assets/scenes/main.rvescene` with no Rust components, use

```toml
id = "orbit"
name = "Orbit"
version = "1.0"
[[scenes]]
path = "/scenes/main.rvescene"
```

For the New Project template, replace the manifest with this configuration to enable a server and a named input action.

```toml
id = "orbit"
name = "Orbit"
developer = "Sun Studio"
version = "1.1.0"
heavy_scripts = "Scripts"
start_scene = "/scenes/main.rvescene"

[[scenes]]
path = "/scenes/main.rvescene"
enabled = true

[layers]
names = ["Default", "UI", "Ships"]
[tags]
names = ["Player"]
[physics]
fixed_hz = 120
max_substeps = 12
[network]
enabled = true
port = 9000
[input]
default_context = "game"
[input.contexts.game.Jump]
kind = "button"
inputs = ["Space"]
```

## Pitfalls

Keep library paths relative to the project directory. Use virtual paths for scene files, migration scripts and string tables. A valid manifest alone does not prove those files exist.

## See also

[Files](files.md) · [Physics](../physics/README.md) · [Audio](../audio/README.md) · [Networking](../networking/README.md) · [Rendering](../rendering/README.md)
