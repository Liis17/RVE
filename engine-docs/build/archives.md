# Archives

RVEPAK stores virtual paths and chunked file data. Game exports generate the archive set automatically. The separate `rvepak` tool, when available, builds and inspects generic sets.

## Concepts

The builder follows enabled scenes, declared assets, prefab references and dependencies. Files merely present on disk can be absent from a game. Use `rve-build explain` to inspect a specific decision.

## Reference

### Game archive assignment

1. `base.rvepak` contains enabled scene files, the app icon, migration script, localization tables, included splash media and generated `/rve/project.toml`, `/rve/assets.toml` and `/rve/prefabs.toml`. Assigning a required base file elsewhere fails.
2. A scene's `[[assets]] archive` explicitly selects an archive. Conflicting explicit assignments involving a scene are errors. Use a stem of 1–64 ASCII letters, digits, hyphens or underscores. Reserve `base` and `shared` for the builder.
3. A heavy prefab's explicit archive applies to its file and dependencies. Conflicting choices exclusively from heavy prefabs resolve to `shared`.
4. Otherwise one owning scene gives `scene-STEM` from its filename without extension. Multiple scenes or only heavy prefab references give `shared`. Choose scene filenames that yield valid archive names.

### Standalone tool

```text
rvepak -h | --help
rvepak build MANIFEST.toml [--no-dedup]
rvepak list DIRECTORY
rvepak verify DIRECTORY
```

`build` prints archive and compression statistics. Deduplication defaults on. Identical content can share a blob within an archive or refer to an earlier archive in manifest order. `--no-dedup` disables that reuse. `list` prints catalog entries including codec and size. `verify` reads and checks data and reports verified blobs, decoded bytes, paths and archives. Pass the containing directory to both. Exit 0 means success, 2 means input or usage error, 1 means operational failure. Diagnostics start with `rvepak:` on stderr. Code 2 also prints usage.

| Manifest key | Meaning |
|---|---|
| `root`, `output` | Required source and new destination directories. Relative paths resolve from the manifest's parent. |
| `[defaults] codec` | `"zstd"` (default), `"lz4"` or `"none"`. |
| `chunk_size` | Bytes per decoded chunk, 1–16777216, default 262144. |
| `zstd_level` | Integer within the linked Zstandard library's supported range, default 3. Applies to Zstandard. |
| `[[archives]] name` | At least one archive. Unique ignoring ASCII case, lowercase `.rvepak` suffix. ASCII letters, digits, dot, underscore and hyphen only. No leading dot or reserved Windows device names. |
| `[[archives.inputs]] path` | Select a regular file or recursive directory under root. `"."` selects all. Each archive must yield files. Paths stay relative to root. Optional `codec`, `chunk_size`, `zstd_level` override defaults independently. |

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
