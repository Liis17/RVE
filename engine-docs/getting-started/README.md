# Getting started

Create and export a first game with the SDK.

## Concepts

The editor saves the project. The builder consumes those saved files.

## Reference

[First project](first-project.md) walks through SDK setup, Play, a command-line smoke test and a first export.

## Examples

From the parent of a saved starter project with SDK tools on PATH, validate the project first.

```sh
rve-build check Orbit
```

```sh
rve-build run Orbit -- --frames 120
```

## Pitfalls

Use a full SDK for the starter Rust crate.

## See also

[Project](../project/README.md)
