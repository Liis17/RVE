# Project settings

Save UTF-8 TOML as `project.rveproject` in the project root. Put root keys before tables. Unknown keys and invalid values can prevent startup (exit 2).

## Concepts

Use strings for identifiers and paths. Unless marked required, optional paths and identifiers default to absent. Integer ranges below use u16 (0–65535), u32 (0–4294967295) and u64 (0–18446744073709551615), subject to TOML's signed integer range. Use finite numbers for floating-point settings.

## Reference

### Identity and content

| Key | Meaning and constraints |
|---|---|
| `id` | Required stable string matching `[A-Za-z0-9_-]{1,64}`. |
| `name`, `version` | Required nonblank display name and version strings. |
| `developer` | Optional publisher string, at most 64 characters, no control characters. |
| `heavy_scripts` | Nonempty project-relative Rust crate directory containing Cargo.toml. Omit for no Rust crate. |
| `[[scenes]]` | Ordered list. Each required `path` is a unique virtual `.rvescene` path. `enabled` defaults to true. Enable at least one. |
| `start_scene` | Virtual path of an enabled scene. Defaults to the first enabled entry. |
| `[tags] names` | Array of unique strings matching the id pattern, initially empty. |
| `[layers] names` | Up to 32 slots using the same pattern. Empty strings preserve gaps. Slots 0 and 1 normalize to `Default` and `UI`. Other named slots must be unique. |
| `[steam] app_id` | Omit the table to leave Steam unconfigured. Otherwise supply a positive u32 Steam application ID. |
| `[save] version`, `migration` | Save schema u32, default 0. Optional virtual `.lua` file defining `migrate(from_version, values)`. Unversioned saves have version 0. |
| `[localization] default_language`, `tables` | Without this section UI displays keys. Otherwise supply a nonempty map of language codes (`[A-Za-z0-9_-]{1,32}`) to distinct virtual string-table paths. The required startup and fallback language must be in that map. |

### Startup and rendering

- `[requirements] min_ram_mb` (u64) and `min_cpu_threads` (u32) default to 0 each. Unmet minimums can stop launch with code 3.
- `[window] fullscreen_hotkey` and `screenshot_hotkey` default to true. F11 toggles borderless fullscreen. F12 saves a PNG in project user data.
- `[runtime] background_tick_hz` is a positive u32, default 30, for background updates.
- `[runtime] fsr_library` points to a Windows loader DLL inside the project. Keep `amd_fidelityfx_upscaler_vk.dll` beside it.
- `[runtime] dlss_library` points to `nvngx_dlss.dll` inside the project. Requires a DLSS-enabled SDK and exactly one of `dlss_project_id` (hex GUID in 8-4-4-4-12 form) or `dlss_application_id` (positive u64). Only the GUID form permits `dlss_engine_version` (nonblank, up to 64 bytes without NUL). Omit all three identity fields without the DLL.
- See [Startup](startup.md) for every `[splash]` and `[[splash.items]]` field and the separate window bootstrap.

### Simulation and sound

| Table | Keys and defaults |
|---|---|
| `[physics]` | `gravity = [0.0, -9.81, 0.0]` in world axes. `fixed_hz = 60` (1–1000), `max_substeps = 8` (1–64 physics steps per update). |
| `[physics.collision_matrix]` | `masks` is exactly 32 u32 values. Bit j in row i selects layer j for layer i. Default all bits set in every row. |
| `[audio]` | `mono_output = false`. `spatializer = "hrtf"` for headphones or `"panning"` for speakers. Optional `acoustic_group_margin` overrides the grouping margin in metres, 0–1000. |
| `[audio]` | `steam_audio_windows` and `steam_audio_macos` are optional project-relative library paths within the project. Supply the host library for acoustic probe baking. |
| `[network]` | `enabled = false`, `port = 7777` (1–65535), `max_clients = 8` (1–64), `tick_hz = 30` (1–240), `timeout_ms = 10000` (1000–120000). |
| `[network]` | `position_step = 0.01` (0.00001–1, maximum rounding error half a step). `interest_radius = 0.0` (nonnegative, zero disables distance filtering). |

### Input

`[input.gamepad] stick_deadzone` defaults to 0.15 in [0,1). `trigger_threshold` defaults to 0.5 strictly between zero and one. With contexts, set `[input] default_context` to an existing context. Without contexts omit it.

Define up to 32 contexts and 128 actions per context with `[input.contexts.CONTEXT.ACTION]`. Both names match `[A-Za-z0-9_]{1,64}`. Required `kind` selects the remaining keys. Each digital slot defaults to an empty array of up to 16 binding names. Do not repeat a binding in a slot. An action shared across contexts must keep the same kind. See [Input](../input/README.md) for names.

- `"button"` uses `inputs`.
- `"axis"` uses `negative` and `positive`.
- `"vector2"` uses `up`, `down`, `left`, `right`.
- Axis analog names include `MouseX`, `MouseY`, `WheelX`, `WheelY` and gamepad axes such as `Gamepad.LeftX`. Vector analog names include `MouseDelta`, `Wheel`, `Gamepad.LeftStick` and `Gamepad.RightStick`. Axis and vector actions accept an optional `analog` binding string and finite `scale` multiplier, default 1.0.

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
