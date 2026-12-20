# Building and shipping

Validate, package and test a saved game.

## Concepts

Choose the SDK for the target platform. Keep each export together.

## Reference

- [Builder commands](builder.md) covers validation, asset tracing, Rust compilation, local runs, exports and SDK assembly.
- [Archives](archives.md) explains RVEPAK placement, compression and the standalone rvepak utility.
- [Distribution](distribution.md) maps the Windows and macOS output and optional libraries.
- [Player and server](runtime.md) covers command lines, exit status and crash diagnostics.

## Examples

From the parent of a saved starter project with SDK tools on PATH, validate the project first.

```sh
rve-build check Orbit
```

```sh
rve-build build Orbit --output OrbitTest
```

## Pitfalls

Choose a new output directory on every export.

## See also

[Getting started](../getting-started/README.md)
