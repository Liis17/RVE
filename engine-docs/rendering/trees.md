# Tree models

A `.rvetree` file describes one procedural model. Use it in a Mesh Renderer or open it in [Tree Generator](../editor/tree-generator.md).

## Concepts

The root sits at the origin with Y up. The first mesh holds the trunk and branches, the next holds double-sided, alpha-tested foliage. Empty parts are omitted, so a leaf-only bush has leaves in slot 0. Bark UVs wrap an integer number of times around each limb and follow distance along its curve. Generated leaf cards map to atlas cells. Custom cards use the full texture, with the base at the bottom.

The built-in shader uses scene wind, vertex tint, leaf transmission and moving shadows. A standard Lit material override keeps tree motion. A custom shader draws that part without tree motion. Mesh colliders omit leaves and stay at rest. For distant LODs, make a separate model with fewer branches and larger, less dense cards.

## Reference

Save UTF-8 TOML under `Assets/`. Only `version` is required. Ranges include both endpoints. Numbers are finite floats unless marked integer. Colors are three linear RGB floats in 0–1. Paths are virtual PNG strings, absent by default.

| Field | Default | Meaning and range |
|---|---|---|
| `version` | required | Integer 1 |
| `style` | `"realistic"` | Smooth geometry or `"ps1"` for faceted geometry and pixel sampling |
| `seed` | 9 | Integer 0–4294967295, repeatable variation |
| `[trunk].height` | 4 | 0 for no trunk or 0.2–60 m |
| `radius` | 0.19 | Base radius before flare, 0.01–3 m |
| `taper` | 0.6 | Fraction lost toward the tip, 0–0.95 |
| `bend` | 0.5 | Curvature, 0–1 |
| `flare` | 0.25 | Extra width at the base, 0–2 |

Each `[[branches]]` table adds one level, up to three. Omit all tables for no branches. Each level grows from the previous one. With no trunk the first level grows from the root.

| Field | Default | Meaning and range |
|---|---|---|
| `count` | 5 | Integer 1–128 per parent |
| `start`, `end` | 0.38, 0.86 | Parent length fractions 0–1, start ≤ end. Ignored at a trunkless root |
| `length` | 0.44 | Parent length multiplier, or metres at a trunkless root, 0.02–3 |
| `tip_length` | 0.75 | Last branch length multiplier, 0.05–3 |
| `radius` | 0.55 | Parent radius multiplier, 0.05–0.95 |
| `angle` | 60 | Degrees from parent, 0–150 |
| `upturn` | 0.35 | Downward to upward bend, −1 to 1 |
| `bend` | 0.3 | Curvature, 0–1 |

The section name in the first column applies until the next section.

| Field | Default | Meaning and range |
|---|---|---|
| `[foliage].layout` | `"clusters"` | Rounded crowns at tips or `"branches"` for sprays along branches |
| `cluster_radius` | 0.85 | Cluster radius, 0.1–10 m |
| `cluster_flatten` | 0.08 | Vertical compression of clusters, 0–0.7 |
| `start` | 0.2 | Bare fraction in branches layout, 0–0.95 |
| `density` | 3 | Coverage, 0–10. Zero removes leaves |
| `leaf_size` | 0.33 | Card length, 0.02–5 m |
| `size_variation` | 0.25 | Fractional length variation, 0–0.9 |
| `tilt` | 34 | Card inclination, 0–90 degrees |
| `[bark].color` | [0.23, 0.17, 0.13] | RGB tint |
| `roughness` | 0.9 | Surface roughness, 0–1 |
| `tile_size` | 0.6 | Target repeat length, 0.05–20 m |
| `texture` | generated | Albedo PNG. Supplying it disables generated normals |
| `normal_texture` | automatic | Optional normal map PNG |
| `[leaves].shape` | `"round"` | Also `"oval"`, `"pointed"`, `"needle"` |
| `per_card` | 1 | Integer 1–64 leaves per card |
| `color_light` | [0.25, 0.6, 0.085] | Upper and outer RGB tint |
| `color_dark` | [0.035, 0.23, 0.075] | Lower and inner RGB tint |
| `color_variation` | 0.35 | Tint variation, 0–1 |
| `outline` | 0.75 | Edge darkening, 0–1 |
| `translucency` | 0.35 | Backlighting, 0–1 |
| `alpha_cutoff` | 0.5 | Mask threshold, 0.05–0.95 |
| `texture` | generated | One RGBA card PNG. Replaces shape, per_card and outline |
| `[wind].sway` | 0.7 | Limb motion, 0–1 |
| `flutter` | 0.4 | Leaf motion, 0–1 |

## Examples

Save this as `Assets/trees/simple.rvetree` and drag it into Scene for a trunk with a single crown.

```toml
version = 1
```

For a low-poly grove, save `Assets/trees/grove.rvetree`, assign `/trees/grove.rvetree` to a Mesh Renderer and duplicate the object.

```toml
version = 1
style = "ps1"
seed = 73

[trunk]
height = 3.5

[[branches]]
count = 4
angle = 55.0

[foliage]
density = 1.8
leaf_size = 0.65

[leaves]
per_card = 5
shape = "oval"
```

## Pitfalls

Unknown fields, invalid values, missing or unreadable required textures and empty models fail loading. Generation rejects more than 8,192 limbs including the trunk or a vertex budget above 200,000. Reduce branch counts or density first. Builds package the description and referenced PNG files. Terrain Mesh foliage requires FBX. Use scene objects for trees.

## See also

[Materials](materials.md) · [Project files](../project/files.md)
