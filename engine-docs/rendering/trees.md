# Tree models

A `.rvetree` file describes one procedural model. Use it in a Mesh Renderer, plant it as terrain foliage or open it in [Tree Generator](../editor/tree-generator.md).

## Concepts

The root sits at the origin with Y up. The first mesh holds the trunk and branches, the next holds double-sided, alpha-tested foliage. Empty parts are omitted, so a leaf-only bush has leaves in slot 0. Bark UVs wrap an integer number of times around each limb and follow distance along its curve. Generated leaf cards map to atlas cells. Custom cards use the full texture, with the base at the bottom.

The built-in shader uses scene wind, vertex tint, leaf transmission and moving shadows. A standard Lit material override keeps tree motion. A custom shader draws that part without tree motion. Mesh colliders omit leaves and stay at rest. For distant LODs of a scene object, make a separate model with fewer branches and larger, less dense cards. Terrain foliage replaces distant trees with billboards by itself.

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
| `texture_color` | `[255, 255, 255]` | Three sRGB bytes (0–255) multiplied into generated atlas RGB. Preserves alpha. Ignored for PNG |
| `falling` | `false` | Emit detached cards from the crown in Tree Generator, Scene, Play and the player |
| `fall_rate` | 2.0 | 0.1–20 cards per second per tree |
| `lifetime` | 8.0 | 0.25–30 seconds, measured in simulation time during play |
| `collisions` | `true` | Remove a card on contact with a supported collider or the preview floor |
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

### Trees in terrain foliage

A mesh foliage type accepts a `.rvetree` as its `model`, next to static FBX and glTF. Set it in the [terrain manifest](../scenes/terrain.md) or in [Foliage Types](../editor/terrain-tools.md#foliage-types-and-rendering). Trees are placed by painting or by generator rules, get random scale and rotation from the type and move in the scene wind as in a Mesh Renderer. `wind_bend` of the type has no effect on them. Per-part `materials` must be standard Lit with Opaque or Mask alpha and keep the tree motion. Foliage has no collision; use scene objects where the player must hit a trunk.

Beyond `billboard_distance`, 60 m by default for `.rvetree`, a tree is drawn as a billboard: two crossed vertical planes with a front and a side picture of the model. FBX and glTF foliage can use billboards too, but its default is 0, which turns them off. Pictures are made when the terrain loads, one set per foliage type, and are not saved to disk.

A billboard is an approximation:

- Each picture has 256 × 512 pixels. A billboard shown close to the camera looks blurred, so do not set the distance too low.
- The planes are vertical and have only two views. Seen from high above, a billboard looks thin and shows its cross.
- Lighting inside the crown and its own shadow are approximated. A small change of brightness can be visible at the switch.
- Limbs sway, but leaves do not flutter.
- Pictures use the base color, tints and materials of the model. Its own normal, occlusion and emissive maps are ignored, and metallic and roughness are averaged.
- In the next 10 m behind `billboard_distance` the tree and the billboard dissolve into each other pixel by pixel. The pattern can be noticeable without temporal anti-aliasing.

While billboards are on, near trees also use simplified sun shadows away from the camera. Shadows of billboards come from the billboard. Bark in foliage does not receive screen-space ambient occlusion, so its crevices look slightly lighter than on the same tree in a Mesh Renderer.

### Performance

The cost of a forest depends mostly on how many full trees are close to the camera. Use these settings in this order:

1. **`billboard_distance`.** The number of full trees grows with the square of the distance: half the distance leaves about a quarter of them. Do not turn billboards off for a large `.rvetree` forest. Without them every tree up to `max_distance` is drawn in full, also in all shadow maps.
2. **Triangles per tree.** Lower foliage `density` first and raise `leaf_size` to keep the crown full, then lower branch `count` or remove a level. More leaves in one card (`per_card`) add detail without triangles. Tree Generator shows the triangle count. The `ps1` style and its presets are the lightest.
3. **Density of the foliage type.** A dense forest hides most of its trees, so fewer trees with larger crowns can look the same. `density` 0.04 is one tree per 25 m² at full painted density.
4. **`max_distance` and `casts_shadow`.** Billboards are cheap, but a very large distance at high density still adds many of them. Undergrowth can often do without shadows.

Counts are limited. At most 1,048,576 instances of all foliage types around the camera are considered, nearest first, and all shadow maps and the main view share 4,194,304 drawn entries. Instances beyond a limit are not drawn. Dense grass next to a dense forest can reach these limits; reduce density or distance.

## Examples

Save this as `Assets/trees/simple.rvetree` and drag it into Scene for a trunk with a single crown.

```toml
version = 1
```

To try falling leaves, save `Assets/trees/fall.rvetree`, drag it into Scene and start Play.

```toml
version = 1

[leaves]
falling = true
texture_color = [170, 220, 80]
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
texture_color = [244, 124, 32]
color_light = [1.0, 1.0, 1.0]
color_dark = [0.42, 0.42, 0.42]
falling = true
fall_rate = 3.5
lifetime = 6.0
collisions = true
```

To plant the same tree as a forest, add a mesh foliage type to a terrain manifest and paint it, or generate it with a [foliage rule](../editor/terrain-generation.md#settings-file).

```toml
[[foliage_types]]
id = 0
name = "Grove"
kind = "mesh"
model = "/trees/grove.rvetree"
density = 0.05
scale = [0.8, 1.3]
max_distance = 1200.0
billboard_distance = 50.0
```

## Pitfalls

Falling leaves are visual particles. Each card uses the crown material, average vertex tint and the first generated atlas cell or the full PNG. A card with several leaves falls as one piece. Scene wind and gusts affect drift. Light and dark colors still multiply the baked texture.

Scene, Game and capture each select up to 64 trees within 40 m of their own camera and keep up to 512 cards per view. The player uses the same limits. Cards born between frames start at their elapsed age. Terrain samples up to 16 trees per 32 × 32 cell tile. Distant and dense forests may shed fewer leaves. Contact tests use the first 256 active non-trigger primitive colliders in scene order. The card center is tested against boxes, spheres and capsules along its path each frame. Collider offsets follow signed scale. Sphere radii use the largest absolute scale, capsule radii use the larger absolute X or Z scale, and capsule cylinder height follows absolute Y scale. Mesh colliders and the terrain surface do not stop cards. Use a box collider under the crown when needed.


Unknown fields, invalid values, missing or unreadable required textures and empty models fail loading. Generation rejects more than 8,192 limbs including the trunk or a vertex budget above 200,000. Reduce branch counts or density first. Builds package the description and referenced PNG files. Terrain foliage follows the same rules: a type whose tree cannot be loaded is skipped with a warning in Console. Trees in foliage disappear beyond `max_distance`, 300 m by default; raise it for forests seen from afar.

## See also

[Terrain manifests](../scenes/terrain.md) · [Terrain tools](../editor/terrain-tools.md) · [Materials](materials.md) · [Project files](../project/files.md)
