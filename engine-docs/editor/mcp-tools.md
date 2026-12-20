# MCP tool reference

Use these names in `tools/call`. Each signature describes the complete arguments object. The result column lists fields in structured content.

## Concepts

A question mark marks an optional key. Omit it to use the default. Empty parentheses mean `{}`. Arrays use brackets, alternatives use a slash, and quoted values are exact strings. Objects reject additional keys in the advertised schema. Component data and script parameters depend on the project. Read their schema before writing.

## Reference

### Read

Folders default to the corresponding root. Asset paths start below Assets. Project file paths include Assets when applicable. Listing is nonrecursive unless requested. Omit kind or level for all. File access can fail on hidden or restricted paths, invalid UTF-8 or oversize files. The project and scene in status can be null. Hierarchy rows include id, name, parent, children, component kinds and prefab origin. Source defaults to edit. Play inspection requires an embedded session. Missing IDs, components and invalid settings produce tool errors. Console reads start at zero-based sequence 0 by default, include that sequence and return up to 100 entries by default. Each entry has sequence, level and message. Script entries can have a null schema when declarations are unavailable. Feed next_since back as since to continue.

| Call | Effect | Result |
|---|---|---|
| `editor_status()` | Current editor, project, scene, selection, and permissions. | `versions,project,scene,dirty,playing,permissions,selection,panel_sizes` |
| `list_assets(folder?: string, recursive?: boolean, kind?: "scene"/"prefab"/"camera_settings"/"post_process"/"screen_shader"/"physics_material"/"material"/"shader"/"model"/"texture"/"hdr"/"audio"/"script"/"other")` | List files and folders below the project Assets directory. | `assets` |
| `list_project_files(dir?: string)` | List immediate project files without the hidden .rve directory. | `entries` |
| `read_text_file(path: string)` | Read a UTF-8 text file inside the project, up to 1 MiB. | `path,content` |
| `get_project_settings()` | Read project.rveproject and bootstrap.rves settings. | `project,bootstrap` |
| `get_scene_hierarchy(source?: "edit"/"play")` | Get the expanded scene hierarchy and component kinds. | `objects,source` |
| `get_object(id: string, source?: "edit"/"play")` | Get an expanded scene object and prefab origin. | `object,origin,source` |
| `get_component(id: string, kind: "transform"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"environment"/"collider"/"rigid_body"/"character_controller"/"audio_source"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"network_identity"/"network_transform")` | Get one component from an expanded scene object. | `id,kind,value` |
| `describe_components()` | Describe default fields for each scene component kind. | `components` |
| `get_asset_settings(path: string)` | Read a camera, post-process, or physics-material settings asset. | `path,settings` |
| `get_script_params_schema(id: string)` | Get declared parameters for scripts attached to an object. | `id,lite,heavy` |
| `get_console_log(since?: integer 0.., level?: "info"/"warn"/"error", limit?: integer 1..1000)` | Read recent editor console entries. | `entries,next_since` |

### Read images

With only view, capture the panel if visible or render offscreen if hidden. The PNG is base64 image content accompanied by view, source, camera, width, height and, for offscreen renders, warmup_frames. A camera ID or either dimension requests an offscreen render. Omitted dimensions use the last valid view size or 1280 × 720. The renderer may impose a smaller maximum. Offscreen warmup defaults to 8 frames. A missing camera, unavailable renderer, concurrent capture or scene switch can fail the request.

| Call | Effect | Result |
|---|---|---|
| `capture_view(view: "scene"/"game", camera_id?: string, width?: integer 1..4096, height?: integer 1..4096, warmup_frames?: integer 1..64)` | Capture the Scene or Game panel as PNG, or render an offscreen view from the editor camera, the game camera, or a camera object. | `PNG+metadata` |

### Edit scene

Requires an editable scene outside Play. Use existing IDs. An empty selection array clears selection. Creation defaults to the root at [0,0,0]. Duplicate defaults to selection. Use null to detach a child. Cycles, conflicting IDs and restricted prefab edits can fail. Both rename operations change IDs. Transform fields include position, rotation in degrees and scale (three numbers each). Component merge defaults to true. For replacement supply the entire value. Transform cannot be removed. Match script and parameter names and types to get_script_params_schema. Children are excluded by default when enabling static. Undo and redo report whether anything changed.

| Call | Effect | Result |
|---|---|---|
| `select_objects(ids: [string])` | Replace the current selection with the listed scene object ids. | `selection` |
| `create_object(kind: "empty"/"camera"/"directional_light"/"point_light"/"spot_light"/"environment"/"mesh"/"prefab", parent?: string/null, position?: [number] ×3, model?: string, prefab?: string)` | Create one scene object. Mesh and prefab kinds require their respective asset path. | `id` |
| `delete_objects(ids: [string] nonempty)` | Delete the listed objects and their descendants in one undoable scene edit. | `deleted` |
| `duplicate_objects(ids?: [string])` | Duplicate the listed objects, or the current selection when ids is omitted. | `ids` |
| `set_parent(id: string, parent: string/null)` | Set an object's parent; pass null to make it a root object. | `id,parent` |
| `rename_object(id: string, new_id: string)` | Change an object's id and update references. | `id` |
| `change_id(id: string, new_id: string)` | Change an object's id and update references. | `id` |
| `set_transform(id: string, transform: object)` | Replace an object's transform. | `id` |
| `set_component(id: string, kind: "transform"/"terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"environment"/"collider"/"rigid_body"/"character_controller"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"network_identity"/"network_transform"/"ui_canvas", value: object, merge?: boolean)` | Merge component JSON over its current value by default, validate, and store one undoable edit. | `id,kind` |
| `remove_component(id: string, kind: "terrain"/"camera"/"mesh_renderer"/"lod_group"/"directional_light"/"point_light"/"spot_light"/"environment"/"collider"/"rigid_body"/"character_controller"/"audio_source"/"audio_zone"/"acoustic_shape"/"acoustic_probes"/"animator"/"particle_emitter"/"network_identity"/"network_transform"/"ui_canvas")` | Remove a component using its scene command and validation rules. | `id,removed` |
| `set_script_param(id: string, kind: "lite"/"heavy", script: string, param: string, value: any)` | Set a JSON scalar or array parameter on a lite or heavy script attached to an object. | `id,script,param` |
| `set_camera_active(id: string, active: boolean)` | Set the active camera through the editor's camera command. | `id,active` |
| `set_static(id: string, static: boolean, children?: boolean)` | Set an own scene object's static flag. Turning it off also clears descendants; children=true marks descendants static too. | `id,static` |
| `undo()` | Undo or redo one scene edit. | `changed` |
| `redo()` | Undo or redo one scene edit. | `changed` |

### Assets

Save untitled scenes with an explicit .rvescene path. Discard defaults to false. Save first to avoid losing work. Use a project directory for open_project and Assets-relative destinations for asset operations. Import defaults to the Assets root and rejects directories or unsupported files. Invalid paths, destination conflicts, missing settings assets, invalid prefab targets and filesystem errors can fail writes. File changes can outlive scene undo. Text writes overwrite existing contents. Rename refuses an existing destination. Import adds a numeric suffix to resolve collisions. Prefab creation writes prefabs/{id}.rveprefab and rejects path separators or an existing file. Settings writes replace the settings of an existing .camerasettings, .postprocess or .rvephysmat file.

| Call | Effect | Result |
|---|---|---|
| `save_scene(path?: string)` | Save the current scene to its existing path or an explicit Assets path. | `path` |
| `open_scene(path: string, discard_changes?: boolean)` | Open a scene from Assets; discard_changes must be true to discard a dirty scene. | `path` |
| `new_scene(discard_changes?: boolean)` | Replace the current scene with a new untitled scene; dirty scenes require discard_changes. | `created` |
| `open_project(dir: string, discard_changes?: boolean)` | Open a directory containing project.rveproject; dirty state requires discard_changes. | `project[,scripts_build]` |
| `write_asset_settings(path: string, value: object)` | Validate and save an existing camera, post-process, or physics-material settings asset. | `path` |
| `create_folder(path: string)` | Create a folder below Assets. | `path` |
| `write_text_file(path: string, content: string)` | Write UTF-8 text to a file below Assets. | `path` |
| `rename_asset(path: string, new_path: string)` | Rename a file or folder within Assets. | `path` |
| `delete_asset(path: string)` | Delete a file or folder below Assets. | `deleted` |
| `import_files(files: [string] nonempty, folder?: string)` | Copy external files into Assets and refresh the Project tree. | `imported` |
| `create_prefab(id: string)` | Save an object subtree as a prefab asset and replace it with an instance. | `path` |
| `apply_to_prefab(id: string)` | Write an instance's overrides to its prefab asset and clear those overrides. | `path` |

### Play

Omit network to use the editor selection. Check editor_status after asynchronous transitions. Pause, resume and commands require embedded Play. An inactive session, conflicting launch or unavailable scripts can prevent a transition. Script compilation also requires build permission. Read command output with get_console_log.

| Call | Effect | Result |
|---|---|---|
| `play_start(network?: boolean)` | Start Play. Optional network=true selects the project's Host mode; false selects Offline. | `status` |
| `play_stop()` | Stop the active Play session. | `status` |
| `play_pause()` | Pause the active Play session. | `paused` |
| `play_resume()` | Resume the active Play session. | `paused` |
| `console_command(command: string)` | Submit a command to the editor console during Play. | `submitted` |

### Build

Server export defaults to false. Use a fresh destination. Busy jobs, missing project or script configuration and invalid destinations can prevent startup. Poll build_status for idle, running, succeeded or failed. Acoustic status also supports cancelling, cancelled, unavailable and up_to_date. Inspect progress, error or reason when present.

| Call | Effect | Result |
|---|---|---|
| `build_scripts()` | Start the configured heavy-scripts build in the background and return immediately. | `status` |
| `build_player(output_dir: string, with_server?: boolean)` | Start a player build in the requested output directory and return immediately. Set with_server to also ship the dedicated rve-server executable. | `status,output_dir` |
| `build_status()` | Return the current or last scripts/player build state and the last 100 output lines. | `status,output_tail` |
| `bake_acoustics()` | Start a Steam Audio bake for the open scene in the background. | `status` |
| `acoustic_bake_status()` | Return the current Steam Audio bake status and progress. | `status[,progress,error,reason]` |

## Examples

After initialization, POST each JSON object separately with your session headers. First check the active project and permissions.

```json
{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"editor_status","arguments":{}}}
```

With the intended scene open and edit_scene enabled, add a light and inspect the result before saving. Undo once if the placement is wrong.

```json
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_object","arguments":{"kind":"point_light","position":[0,3,0]}}}
```

```json
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"capture_view","arguments":{"view":"game","width":1280,"height":720}}}
```

### Starter project calls

Use these as the arguments object in the call envelope above. Try edits independently on a disposable copy of the starter main scene. For the second inspection example in each row, leave the original IDs intact.

| Tool | Minimal arguments | Another use |
|---|---|---|
| list_assets | `{}` | `{"recursive":true,"kind":"script"}` |
| list_project_files | `{}` | `{"dir":"Assets"}` |
| read_text_file | `{"path":"project.rveproject"}` | `{"path":"Assets/scripts/jump.lua"}` |
| get_scene_hierarchy | `{}` | `{"source":"play"}` during embedded Play |
| get_object | `{"id":"cube"}` | `{"id":"camera","source":"play"}` during embedded Play |
| get_component | `{"id":"camera","kind":"camera"}` | `{"id":"cube","kind":"mesh_renderer"}` |
| get_asset_settings | `{"path":"cameras/default.camerasettings"}` | `{"path":"cameras/default.postprocess"}` |
| get_script_params_schema | `{"id":"cube"}` | `{"id":"camera"}` |
| get_console_log | `{}` | `{"since":0,"level":"error","limit":20}` |
| capture_view | `{"view":"scene"}` | `{"view":"game","camera_id":"camera","warmup_frames":4}` |
| select_objects | `{"ids":[]}` | `{"ids":["cube","sun"]}` |
| create_object | `{"kind":"empty"}` | `{"kind":"point_light","parent":"cube","position":[0,2,0]}` |
| duplicate_objects | `{}` with selection | `{"ids":["cube","sun"]}` |
| set_parent | `{"id":"cube","parent":null}` | `{"id":"cube","parent":"sun"}` |
| set_component | `{"id":"cube","kind":"transform","value":{"position":[0,2,0]}}` | `{"id":"cube","kind":"transform","value":{"scale":[2,1,2]},"merge":true}` |
| set_script_param | `{"id":"cube","kind":"lite","script":"/scripts/jump.lua","param":"height","value":3.0}` | `{"id":"camera","kind":"heavy","script":"Orbit","param":"radius","value":8.0}` |
| set_static | `{"id":"sun","static":false}` | `{"id":"sun","static":true,"children":true}` |
| save_scene | `{}` on a named scene | `{"path":"scenes/review.rvescene"}` |
| play_start | `{}` | `{"network":false}` |

### Session recipes

All calls below with empty arguments take `{}`. Use the status result to decide when to continue.

- **Review before editing.** Call editor_status, get_project_settings and describe_components. Check the active project, start scene and component defaults. After changing a field, call undo and inspect it. Use redo to restore the edit.
- **Test a script change.** Call build_scripts and poll build_status until succeeded. Start embedded Play, call play_pause, inspect the play hierarchy, then call play_resume. Submit console_command with `{"command":"help"}`, read get_console_log and call play_stop.
- **Check acoustics.** Read acoustic_bake_status. When a bake is needed and available, call bake_acoustics and follow acoustic_bake_status until it leaves running or cancelling. Inspect error or reason before retrying.

## Pitfalls

Check isError and read the text content before using a result. A denied permission, stale queued request, invalid argument or editor error may leave no usable result. Re-read status before retrying writes.

## See also

[Connection and permissions](mcp-server.md)
