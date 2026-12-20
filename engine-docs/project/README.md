# Project

Configure the files that define a game.

## Concepts

Keep the manifest at the project root and virtual resources under Assets.

## Reference

- [Files and virtual paths](files.md) explains asset references, scripts and the heavy prefab list.
- [Project settings](settings.md) defines the TOML manifest and validation rules.
- [Startup](startup.md) covers bootstrap settings and splash screens.

## Examples

From the parent of a saved starter project with SDK tools on PATH, validate the project first.

```sh
rve-build check Orbit
```

```sh
rve-build explain Orbit /scenes/main.rvescene
```

## Pitfalls

Do not prefix virtual paths with the Assets directory name.

## See also

[Building and shipping](../build/README.md)
