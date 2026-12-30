# Archives

RVEPAK stores virtual paths and chunked file data. Game exports generate the archive set automatically. The separate `rvepak` tool, when available, builds and inspects generic sets.

## Concepts

The builder follows enabled scenes, declared assets, prefab references and dependencies. Files merely present on disk can be absent from a game. Use `rve-build explain` to inspect a specific decision.

## Reference

### Automatic character assets

Creating a [native character](../scenes/characters.md) marks newly declared models and clips with `auto_character = true` in `[[assets]]`. When a model or clip is replaced or removed, the builder can omit the unused file without editing the declaration or deleting the project file.

The builder checks mesh models, LOD models, Animator clip lists and script parameters (including arrays and defaults) for each enabled scene and heavy prefab. It also checks spawnable templates, including the original assets of a placed prefab with overrides. A reference in another included scene or prefab can still bring the file into the release.

Manual declarations and explicit `archive` assignments on asset entries keep the file. If code constructs a path at runtime, remove `auto_character` from that asset entry to include it explicitly.

### Built-in Lit textures

Player exports keep the original PNG files and ready models. The builder also places a texture table and KTX2 files under the reserved `/rve/lit/` prefix in the same archive as their source. This increases package size. Each file contains every mip level through 1×1. The player uploads supported BC formats directly and decodes the same levels to RGBA8 on devices without the required sampling and transfer support. Older packages without a table follow the original path. A missing or damaged file referenced by a table is a load error.

The player checks each archive copy and each material role before sharing identical data. Both check and build enforce the player limits of 65,536 Lit entries and 512 MiB of unique compressed blocks per scene including its fast prefab templates. Each heavy prefab has its own limits. Each referenced table counts once, even across repeated objects. Identical payloads count once by hash across archives. KTX2 headers count only toward the separate file read limit. Mesh foliage uses these textures for rendering. When baking a billboard, the CPU still reads the original model and PNG maps.

For example, a PNG shared by a UI button and a Lit base color remains available to the UI. The material uses BC7 sRGB with linear alpha. Emissive maps use the same format.

For another example, a glTF image shared by metallic-roughness and occlusion produces two linear variants. BC7 stores the green roughness and blue metallic channels. BC4 stores red occlusion. BC5 normal maps store XY and reconstruct positive Z before normal scaling. A negative Z texel keeps the whole normal map on the original path.

Loose projects, custom Surface properties, separate metallic and roughness maps, Lit height maps and HDR environments keep their existing formats. The builder can regenerate `.rve/texture-cache` from source assets.

### Terrain data

Graphical exports keep the PNGs and add a versioned table for each manifest under `/rve/lit/terrain/v1/`. The manifest archive owns the layer payloads. Grass cards share the Lit base-color table of their PNG. Both count toward the Lit scene limits above. Server-only exports omit these derived textures.

The builder reads layer dimensions from PNG headers before allocating the common arrays. It checks the original bytes of layer maps and foliage textures on repeated reads and against the packed data. Changing one of these PNGs during a build can stop publication even if the file size stays the same. Both the decoded PNG buffer and the expanded RGBA8 image must fit within 512 MiB each. The builder validates the original normals even when a negative Z prevents BC5 encoding. For grass cards the builder also checks that the full decoded RGBA8 mip chain fits within 512 MiB before encoding. A 10240×10240 card exceeds this limit even though its base level fits. Server-only builds validate the PNG without preparing a mip chain.

The builder uses the scalar Balanced encoder. Check and Explain can reuse the content cache but never write it. Build publishes validated entries atomically. Repeated maps with the same role, dimensions, pixels and recipe are encoded once per run. Changing one source can change the common dimensions and invalidate other layers.

The player checks support separately for each array. It can decode the same mip levels to RGBA8 or R8 when required. Each terrain has a separate 512 MiB limit for its three physical layer arrays, including every layer, default, repeated map and mip in the chosen formats. If fallback exceeds this limit, reduce texture dimensions or layer count.

Graphical builds regenerate [far data](../scenes/terrain.md#derived-far-data) from the saved chunks. A terrain usually gets one RVTF v2 file per occupied 16 × 16 region. A shared manifest gets one format across all scenes. For up to 1,024 chunks, a scene that exceeds the regional budgets or explicitly lists the legacy `<stem>.chunks/far.rvetfar` selects RVTF v1 for that manifest. For larger terrain either condition fails the build. Remove the explicit v1 dependency or reduce the scene's terrain resource costs. Server-only builds omit far data unless the legacy file is explicitly required for a manifest of up to 1,024 chunks. Both server modes validate every source chunk and its seams. The [server loading mode](../physics/terrain-collision.md#dedicated-server) determines whether the 2 MiB streaming limit applies to a server-only path. Shared paths must satisfy every scene using them.

Both `.rvetchunk` and `.rvetfar` already use Zstandard internally, so the archive stores their bytes uncompressed. This also applies to explicitly listed `.rvetchunk` files without a manifest. A regional file uses 32 KiB archive blocks. Its header and index fit in the first block. Reading any part of a block verifies the entire block, including bytes outside the requested range. These storage settings follow the shared data when an identical file in another archive owns it. [Navigation meshes](../scenes/navigation.md#baking-in-builds) use the selected archive compression and support range reads.

Keep the full archive set together. A missing or damaged required region at startup fails scene loading. Damage found later while streaming can leave part of the terrain unavailable. Rebuild the game from the saved sources to repair it.

### Game archive assignment

1. `base.rvepak` contains enabled scene files, the app icon, migration script, localization tables, included splash media and generated `/rve/project.toml`, `/rve/assets.toml` and `/rve/prefabs.toml`. Assigning a required base file elsewhere fails.
2. A scene's `[[assets]] archive` explicitly selects an archive. Conflicting explicit assignments involving a scene are errors. Use a stem of 1–64 ASCII letters, digits, hyphens or underscores. Reserve `base` and `shared` for the builder.
3. A heavy prefab's explicit archive applies to its file and dependencies. Conflicting choices exclusively from heavy prefabs resolve to `shared`.
4. Otherwise one owning scene gives `scene-STEM` from its filename without extension. Multiple scenes or only heavy prefab references give `shared`. Choose scene filenames that yield valid archive names.

For example, declare this file in main.rvescene. With no other owner it goes to `scene-main.rvepak`. Add the same declaration in second.rvescene and it moves to `shared.rvepak`.

```toml
[[assets]]
path = "/textures/checker.png"
```

To keep the texture in a specific pack, replace the first declaration with this one. A different explicit scene assignment would fail.

```toml
[[assets]]
path = "/textures/checker.png"
archive = "terrain"
```

Check both decisions after saving.

```sh
rve-build explain Orbit /textures/checker.png
rve-build explain Orbit /scenes/main.rvescene
```

### Standalone tool

```text
rvepak -h | --help
rvepak build MANIFEST.toml [--no-dedup]
rvepak list DIRECTORY
rvepak verify DIRECTORY
```

`build` prints archive and compression statistics. Deduplication defaults on. Identical content can share a blob within an archive or refer to an earlier archive in manifest order. `--no-dedup` disables that reuse. `list` prints catalog entries including codec and size. `verify` reads and checks data and reports verified blobs, decoded bytes, paths and archives. Pass the containing directory to both. Exit 0 means success, 2 means input or usage error, 1 means operational failure. Diagnostics start with `rvepak:` on stderr. Code 2 also prints usage.

### `rvepak build`

| Argument | Type | Default | Result |
|---|---|---|---|
| `MANIFEST` | TOML file | required | Write archives to new output directory |
| `--no-dedup` | switch | off | Store duplicates independently |

Returns 0 on success, 2 on invalid input and 1 on operational failure.

```sh
rvepak build all.toml
rvepak build split.toml
```

### `rvepak list`

| Argument | Type | Default | Result |
|---|---|---|---|
| `DIRECTORY` | path | required | Show catalog sizes and codecs |

Returns 0 on success, 2 on invalid input and 1 on operational failure.

```sh
rvepak list AllData
rvepak list SplitData
```

### `rvepak verify`

| Argument | Type | Default | Result |
|---|---|---|---|
| `DIRECTORY` | path | required | Read blobs and check integrity |

Returns 0 on success, 2 on invalid input and 1 on operational failure.

```sh
rvepak verify AllData
rvepak verify SplitData
```

### `rvepak --help`

| Argument | Type | Default | Result |
|---|---|---|---|
| `--help, -h` | switch | off | Print usage |

Returns 0 on success, 2 on invalid input and 1 on operational failure.

```sh
rvepak --help
rvepak -h
```

### `rvepak build --no-dedup`

| Argument | Type | Default | Result |
|---|---|---|---|
| `--no-dedup` | switch | off | Place after manifest to disable blob reuse |

Returns 0 on success, 2 on invalid input and 1 on operational failure.

```sh
rvepak build split.toml --no-dedup
rvepak build all.toml --no-dedup
```

### Manifest root

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `root` | directory | required | Source relative to manifest or absolute |
| `output` | directory | required | New destination relative to manifest or absolute |

### `[defaults]`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `codec` | string | zstd | none, lz4 or zstd |
| `chunk_size` | integer | 262144 | 1–16777216 decoded bytes |
| `zstd_level` | integer | 3 | Supported Zstandard compression level |

### `[[archives]]`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `name` | string | required | Unique .rvepak filename, restrictions below |
| `inputs` | table array | required | Must select files |

### `[[archives.inputs]]`

| Key | Type | Default | Meaning and constraints |
|---|---|---|---|
| `path` | string | required | File or recursive directory under root |
| `codec` | string | inherited | none, lz4 or zstd |
| `chunk_size` | integer | inherited | 1–16777216 decoded bytes |
| `zstd_level` | integer | inherited | Supported Zstandard level |

Archive names are unique ignoring ASCII case. Use ASCII letters, digits, dots, underscores and hyphens, a lowercase `.rvepak` suffix, no leading dot and no reserved Windows device names. Each input overrides compression fields independently. Select `.` for the entire root.

Writers produce v2. A path maps to a local blob or an external archive/blob pair. Chunks carry decoded-content hashes. Empty files have zero chunks. Default read limits include 256 MiB for a result, 256 MiB aggregate serialized indexes and 512 MiB read working memory.

## Examples

Save `all.toml` beside `Assets/` and run the commands from that directory with the standalone utility on your search path.

```toml
root = "Assets"
output = "AllData"
[[archives]]
name = "all.rvepak"
[[archives.inputs]]
path = "."
```

```sh
rvepak build all.toml
rvepak list AllData
rvepak verify AllData
```

For the starter assets save `split.toml` beside `all.toml`. This example selects only scenes and models.

```toml
root = "Assets"
output = "SplitData"
[defaults]
codec = "zstd"
chunk_size = 262144
zstd_level = 3
[[archives]]
name = "levels.rvepak"
[[archives.inputs]]
path = "scenes"
codec = "zstd"
zstd_level = 5
[[archives]]
name = "geometry.rvepak"
[[archives.inputs]]
path = "models"
codec = "lz4"
chunk_size = 1048576
```

```sh
rvepak build split.toml --no-dedup
rvepak list SplitData
rvepak verify SplitData
```

## Pitfalls

Avoid symlinks and overlapping selectors that produce duplicate virtual paths. Keep the entire set together for external references. Generic manifests do not generate the game's registry or convert source assets. Use the builder for playable exports.

## See also

[Builder commands](builder.md) · [Project](../project/README.md)
