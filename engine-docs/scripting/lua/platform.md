# Filesystem, window and dialogs

Use operating-system paths and request window operations.

## Concepts

File operations run immediately with process permissions. Window and dialog requests go through the active callback. A dialog returns an ID so the game can keep updating while the user chooses a path.

## Reference

### Dialog options

| Field | Type | Default | Meaning and limits |
|---|---|---|---|
| title | string | nil | Dialog caption |
| directory | string | nil | Initial OS directory |
| file_name | string | nil | Suggested name |
| filters | array | empty | Each entry has a string name and an extensions array of strings |

### `rve.fs.read`

`rve.fs.read(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |

Returns a binary Lua string and nil on success. I/O failure returns nil and an error string. Invalid arguments raise errors.

### `rve.fs.list`

`rve.fs.list(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |

Returns a sorted array of entry names and nil. Names exclude the directory prefix. I/O failure returns nil and an error string. Invalid arguments raise errors.

### `rve.fs.write`

`rve.fs.write(path, data)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |
| `data` | string | required | any bytes |

Replaces or creates a file. Returns true and nil. I/O failure returns nil and an error string. Invalid arguments raise errors.

### `rve.fs.append`

`rve.fs.append(path, data)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |
| `data` | string | required | any bytes |

Adds bytes to a file, creating it if needed. Returns true and nil. I/O failure returns nil and an error string. Invalid arguments raise errors.

### `rve.fs.create_dir`

`rve.fs.create_dir(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |

Creates the directory and missing parents. Returns true and nil. I/O failure returns nil and an error string. Invalid arguments raise errors.

### `rve.fs.exists`

`rve.fs.exists(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |

Returns true for an existing path. Missing or inaccessible metadata gives false. Invalid paths raise errors.

### `rve.fs.is_dir`

`rve.fs.is_dir(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | required | nonempty UTF-8 OS path |

Returns true for a directory. Missing or inaccessible metadata gives false. Invalid paths raise errors.

### `rve.window.fullscreen`

`rve.window.fullscreen()`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| None | — | — | — |

Returns the current fullscreen flag. Requires an active callback.

### `rve.window.set_fullscreen`

`rve.window.set_fullscreen(enabled)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `enabled` | boolean | required | true or false |

Queues a fullscreen change. Returns nothing. Invalid arguments or rejected requests raise errors.

### `rve.window.screenshot`

`rve.window.screenshot(path)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `path` | string | automatic | nonempty UTF-8 OS path |

Queues a capture. Returns nothing. Invalid arguments or rejected requests raise errors.

### `rve.dialog.open_file`

`rve.dialog.open_file(options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `options` | table | nil | dialog fields above |

Requests one existing file and returns an integer request ID. Invalid arguments or rejected requests raise errors.

### `rve.dialog.open_files`

`rve.dialog.open_files(options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `options` | table | nil | dialog fields above |

Requests multiple files and returns an integer request ID. Invalid arguments or rejected requests raise errors.

### `rve.dialog.save_file`

`rve.dialog.save_file(options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `options` | table | nil | dialog fields above |

Requests a destination for saving and returns an integer request ID. Invalid arguments or rejected requests raise errors.

### `rve.dialog.pick_folder`

`rve.dialog.pick_folder(options)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `options` | table | nil | dialog fields above |

Requests a directory and returns an integer request ID. Invalid arguments or rejected requests raise errors.

### `rve.dialog.poll`

`rve.dialog.poll(id)`

| Parameter | Type | Default | Allowed values |
|---|---|---|---|
| `id` | integer | required | request ID |

Returns nil while pending, an empty array on cancellation or an array of selected paths. Consume the result once. Invalid arguments or rejected requests raise errors.

## Examples

Save as `Assets/scripts/platform1.lua` and attach [as a lite script](lifecycle.md). Run in a windowed player.

```lua
local S = {}
function S:on_start()
  rve.log(rve.window.fullscreen())
end
return S
```

Save as `Assets/scripts/platform2.lua` and attach [as a lite script](lifecycle.md). Select a text file in a desktop player.

```lua
local S = {}
function S:on_start()
  self.request = rve.dialog.open_file({filters={{name="Text",extensions={"txt"}}}})
end
function S:on_update(dt)
  if not self.request then return end
  local paths = rve.dialog.poll(self.request)
  if not paths then return end
  self.request = nil
  if paths[1] then
    local bytes,err = rve.fs.read(paths[1])
    if bytes then rve.log(#bytes) else rve.log_error(err) end
  end
end
return S
```

Save as `Assets/scripts/platform3.lua` and attach it to a scene object using the [lite script setup](lifecycle.md). Write a local diagnostic file in a writable working directory. Run once in a desktop player.

```lua
local S = {}
function S:on_start()
  local fs = rve.fs
  assert(fs.create_dir("reports"))
  if fs.is_dir("reports") then
    local path = "reports/session.txt"
    if not fs.exists(path) then assert(fs.write(path,"Session\n")) end
    assert(fs.append(path,"Started\n"))
    for _,name in ipairs(assert(fs.list("reports"))) do print(name) end
  end
  rve.window.set_fullscreen(false)
  rve.window.screenshot()
end
return S
```

In the [Rust SDK](../rust/README.md) Probe example, replace the Script implementation in `Scripts/src/lib.rs` with this one.

```rust
use rve_sdk::{Context, Script};

struct Probe;

impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        ctx.log_info(ctx.is_fullscreen().to_string());
    }
}
```

Save as `Assets/scripts/platform4.lua` and attach once. Send a message named `choose` with a string payload of `files`, `save` or `folder`. This example only logs selections.

```lua
local S = {}
function S:on_message(sender,name,value)
  if name ~= "choose" or self.request then return end
  if value == "files" then
    self.request = rve.dialog.open_files({title="Select notes"})
  elseif value == "save" then
    self.request = rve.dialog.save_file({file_name="notes.txt"})
  elseif value == "folder" then
    self.request = rve.dialog.pick_folder({title="Select output directory"})
  end
end
function S:on_update(dt)
  if not self.request then return end
  local paths = rve.dialog.poll(self.request)
  if not paths then return end
  self.request = nil
  for _,path in ipairs(paths) do print(path) end
end
return S
```

## Pitfalls

File writes survive a failed callback. Choosing a save path does not write the file. Poll each ID until a result arrives.

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
