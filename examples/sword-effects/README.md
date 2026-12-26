# Sword effects

A stone sentinel drags a sword along a curved path and strikes the floor. The scene shows how trails, mesh particles and decals work together in one Lua script. It needs no input and repeats every 12 seconds.

From `build/` in the repository root:

```sh
cargo run -p rve-player -- --project ../examples/sword-effects
```

Press **R** to start the cycle again at any moment.

## Timeline

| Time, s | What happens |
|---|---|
| 0–0.6 | Ready pose with the tip on the floor |
| 0.6–4.8 | Walk along a spline. The tip cuts a groove and throws crumbs, and is lifted between 2.4 and 3.0 |
| 4.8–5.86 | Wind-up |
| 5.86–6.0 | Swing with a light arc |
| 6.0 | Hit: a crack and two bursts of debris along the blade |
| 6.0–10.6 | The debris settles and shrinks away, the groove fades, the crack closes |
| 10.2–12 | The sentinel raises the sword over a clean floor |

## Where to look

| Effect | Component | Object |
|---|---|---|
| Groove | `trail_renderer`, source `points` | `groove` |
| Arc | `trail_renderer`, source `blade` | `arc`, a child of the sword |
| Crumbs | `particle_emitter`, mesh mode, `cone` | `crumbs` |
| Debris | `particle_emitter`, mesh mode, `segment` and `cone` | `debris_line`, `debris_front` |
| Crack | `decal` in `prefabs/crack.rveprefab` | spawned by the script |

`Assets/scripts/scenario.lua` drives everything. Poses depend only on the time of the cycle, contacts come from rays that hit only the `Floor` layer.

## Limits

- Debris collides with the depth image, so it lands only on the floor that the camera sees. The camera stands still from the wind-up until the crack closes.
- A piece that has come to rest does not fall when its support leaves. The sword stays in the floor until the debris is gone.
- A script cannot fade a decal. The crack closes by shrinking its width.

`python generate_assets.py` recreates the models and textures byte for byte.
