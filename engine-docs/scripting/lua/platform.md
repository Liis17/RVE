# Filesystem, window and dialogs

Use operating-system paths and request window operations.

## Reference

`rve.fs.read(path) → bytes,error`, `rve.fs.list(path) → names,error`, `rve.fs.write(path,data)`, `rve.fs.append(path,data)`, `rve.fs.create_dir(path)` run immediately with process permissions. Paths are nonempty UTF-8 OS strings. Data is a binary Lua string. Write replaces contents, append adds bytes, directory creation includes parents. Mutations return true,nil on success. I/O failures return nil and an error string. `rve.fs.exists(path)`, `rve.fs.is_dir(path)` return booleans. Bad argument types raise errors. File effects survive callback failure.

`rve.window.fullscreen() → boolean`, `rve.window.set_fullscreen(boolean)`, `rve.window.screenshot(path?)` inspect state or queue window requests. Omit the path for automatic destination selection.

`rve.dialog.open_file(options?)`, `rve.dialog.open_files(options?)`, `rve.dialog.save_file(options?)`, `rve.dialog.pick_folder(options?)` return integer request IDs. Optional string fields are `title`, `directory`, `file_name`. `filters` is an array of tables with `name` and `extensions` (string array). `rve.dialog.poll(id) → string[]?` returns nil while pending, an empty array on cancellation or selected OS paths. Read once and retire the ID. Invalid requests and unavailable operations can raise errors.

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

## See also

[Lua index](README.md) · [Script concepts](../README.md) · [Rust equivalents](../rust/README.md)
