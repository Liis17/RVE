# Real-world terrain

Import measured heights and OpenStreetMap (OSM) objects from files on your disk, then generate a terrain that follows real relief, roads, forests, fields and water.

## Concepts

The import reads two kinds of source data. Either one is enough:

- **GeoTIFF** files hold heights. National mapping agencies publish elevation models, and several global models exist with a sample about every 30 m. Prefer a *terrain* model. A *surface* model includes treetops and roofs, so forests and towns appear as bumps.
- **OSM** files (`.osm` or `.osm.pbf`) hold roads, land use, water and buildings. Use a regional extract or export a small bounding box. Download services and map tools offer both.

The editor does not download anything. It converts the selected files to one **real-world area**, a `.rvegeo` file in `Assets/`. The area is a square with a center in degrees and a side in kilometres. Source files stay where they are and are not copied into the project.

The generator settings then place the area on the terrain. Real metres are measured from the center of the area: X points east, −Z points north. Without an offset the center lies at the terrain origin `(0, 0)`, the corner of chunk `(0, 0)`. Center the grid around that corner, for example origin `[-4, -4]` and size `[8, 8]`.

An area has three uses, which work independently:

1. **Relief.** The Real World base takes heights from the area.
2. **Roads.** The terrain is graded under roads with any base, including Noise and Heightmap.
3. **Rules.** Layer and foliage rules can be limited to classes such as `forest` or `water`, with any base.

Generation order is relief, erosion, roads, layers, foliage. The result is ordinary terrain chunks. Roads, buildings, bridges and water are not turned into models: the import shapes and paints the ground only.

A `.rvegeo` file is an editor-only source, like a heightmap. Builds do not include it, and the game does not need it. Keep it in version control if other people regenerate the terrain. Project shows it as **GEO AREA**, Inspector as **Real World Area**. Renaming or moving it with **Update references** updates generator settings that use it.

## Reference

### Import Real World window

Select a terrain outside Play, open **Terrain Tools → Generate…** and press **Import…** under **Real World Area**.

| Control | Default | Range and effect |
|---|---|---|
| Add GeoTIFF… | no files | Up to 16 `.tif` or `.tiff` files in one coordinate system. Where files overlap, the upper one with data wins. Remove takes a file off the list |
| Choose OSM… | no file | One `.osm` or `.osm.pbf` file, up to 2 GiB |
| Latitude (°) | 0 | −80 to 84, WGS84 |
| Longitude (°) | 0 | −180 to 180, WGS84 |
| Center of File | | Sets latitude and longitude to the middle of all height files. It happens by itself when you add the first files and both fields are still 0 |
| Area Size (km) | covers the terrain grid at the current scale and offset, rounded up to 0.1 km | 1–200. Side of the square area |
| File in Assets | path of the current area, or the terrain path with the `.rvegeo` extension | Path relative to `Assets/`. The extension must be `.rvegeo` and the folder must exist |
| Import | | Starts the import. It needs at least one height or OSM file |

With only an OSM file, enter the center yourself. The default size is calculated when the window opens. Reopen the window after changing the grid or the scale.

The import runs in the background with a progress bar. The scene stays editable, but Generate All, Apply Layers and Apply Foliage wait until it ends. **Cancel**, closing the window, starting Play and changing the project cancel it, and no file is written. An import cannot be cancelled once it is writing its file. It cannot start during Play, terrain generation, a player build or another import.

If the file exists, the window asks to **Overwrite** or **Keep File**. Undo does not restore the old content of an overwritten file.

After a successful import one Undo step changes the generator settings:

- `[geo].path` points to the new file. Scale, offset and road settings are kept.
- With heights, `base_height` becomes the lowest height of the area, and Real World becomes the base.
- With heights, erosion that still has its default values becomes weaker, because the defaults are meant for noise and would carve real relief away: strength 0.1, duration 0.2, rain 0.3, thermal 0.1, talus angle 38. Erosion you have changed stays. Choosing **Real World** as the base by hand does the same, and switching to another base restores the defaults if the weaker values are untouched.

Undo restores the settings and leaves the `.rvegeo` file in place. Save the scene to keep the settings. If the scene, the terrain or its generator settings changed during the import, the file is saved but the settings are left alone, with a message. Select the file under Real World Area to use it.

The window then reports:

| Line | Meaning |
|---|---|
| Filled holes | Share of the height grid without source data. These points are filled smoothly from their surroundings. A large share usually means that the files do not cover the area |
| Skipped objects | OSM objects at the area that were lost completely or in part: broken outlines, missing lines or points |
| Objects | Number of imported objects of each class |
| © OpenStreetMap contributors | Shown for OSM data as a reminder to credit it in your game |

### GeoTIFF support

| Property | Supported |
|---|---|
| Bands | One |
| Samples | Signed or unsigned 16/32-bit integer, 32/64-bit float |
| Layout | Strips or tiles, at most 512 MiB each when decoded |
| Compression | None, Deflate, LZW |
| Coordinate system | Geographic EPSG 4326, 4258, 4269; Web Mercator 3857; UTM 32601–32660, 32701–32760, 25828–25838, 26901–26923 |
| Placement | Pixel scale with a tie point, or a transformation without rotation; area and point pixels |
| Heights | Metres. Other vertical units, a band scale or a band offset are rejected. The GDAL metadata of every band is checked, and malformed metadata rejects the file |
| No data | NaN, infinity, the GDAL no-data value, and −32768 in signed 16-bit files without that value |

ETRS89 and NAD83 coordinates are treated as WGS84, which can shift the result by up to about 2 m. For any other system the error suggests a conversion with the separate GDAL tools:

```sh
gdalwarp -t_srs EPSG:4326 input.tif output.tif
```

The height grid uses the finest sample spacing of the files that touch the area, at most 8192 samples per side. Larger areas average the source. For example, a 200 km area has a sample about every 24 m.

### Classes and OSM tags

Every imported object gets one of 14 classes. Use the lowercase names in files and MCP. The class is the first match in this order: `building`, `road`, `track`, `path`, `railway`, the area classes from `forest` to `urban`, waterway lines.

| Class | OSM tags |
|---|---|
| `building` | `building` with any value except `no` |
| `road` | `highway` = `motorway`, `trunk`, `primary`, `secondary`, `tertiary` and their `_link` values, `residential`, `unclassified`, `living_street`, `service` |
| `track` | `highway=track` |
| `path` | `highway` = `path`, `footway`, `cycleway`, `bridleway`, `steps`, `pedestrian` |
| `railway` | `railway` = `rail`, `light_rail`, `narrow_gauge`, `tram` |
| `forest` | `landuse=forest`, `natural=wood` |
| `scrub` | `natural` = `scrub`, `heath` |
| `grass` | `landuse` = `grass`, `meadow`; `natural=grassland`; `leisure=park` |
| `farmland` | `landuse` = `farmland`, `orchard`, `vineyard` |
| `water` | `natural=water`, `landuse=reservoir`, `waterway=riverbank`; lines `waterway` = `river`, `canal`, `stream` |
| `wetland` | `natural=wetland` |
| `sand` | `natural` = `sand`, `beach` |
| `rock` | `natural` = `bare_rock`, `scree` |
| `urban` | `landuse` = `residential`, `commercial`, `industrial`, `retail` |

Other tags are ignored. Different objects can overlap: a building usually lies inside an `urban` area, and both classes apply there. Area classes need a closed line or a multipolygon relation. Roads and waterways stay lines when they are closed, unless they also have `area=yes`. As multipolygons they are areas.

The width of a line comes from its `width` tag (1–60 m), then from `lanes` × 3.5 m in the same range, then from this table. Values outside the range are ignored, and no line in a `.rvegeo` file is wider than 60 m. The road width scale applies later and can make a road wider on the terrain.

| Type | Width |
|---|---|
| `motorway`, `trunk`, `primary`, `secondary`, `tertiary` | 10.5, 10, 9, 8, 7 m |
| `residential`, `unclassified` | 6 m |
| `living_street` and `_link` roads | 5 m |
| `service` | 4 m |
| `track` | 3 m |
| `pedestrian`, `cycleway`, `path` | 4, 2.5, 1.5 m |
| `footway`, `bridleway`, `steps` | 2 m |
| `rail`, `light_rail`, `narrow_gauge` and `tram` | 4, 3.5, 3 m |
| `river`, `canal`, `stream` | 20, 10, 2 m |

Tunnels are not imported, except passages through buildings, which stay on the ground. A bridge affects neither rules nor heights, so the ground below it stays natural.

### Real World Area settings

These settings are the `[geo]` table of the `.rveterraingen` file. The section works with every base. **Remove Area** clears it, after you choose another base.

| Control | Field | Default | Range, unit and effect |
|---|---|---|---|
| Area selector | `path` | required | Assets-relative virtual path of a `.rvegeo` file |
| Scale | `scale` | 1 | 0.01–10. Terrain metres per real metre |
| Height scale | `height_scale` | same as `scale` | 0.01–10. Terrain metres per real metre of height. **Follow Scale** removes the field |
| Base height (m) | `base_height` | 0 | −1000000 to 1000000 real metres. Real height placed at Y = 0. Import sets it to the lowest height of the area |
| Offset X (m), Offset Z (m) | `offset` | [0, 0] | −100000 to 100000 real metres each. Point of the area, east (X) and south (Z) of its center, placed at the terrain origin |

The height of a point is `(real height − base_height) × height_scale`, plus noise. The noise amplitude is **Detail (m)** of the Real World base: `detail` in `[base]`, 0–100 m, default 0. Detail adds small forms that a coarse source lacks.

The area must cover the whole grid. For Generate All the needed side in real metres is twice the largest distance from the center of the area to an edge of the grid along X or Z: `2 × |edge ÷ scale + offset|`. A grid of 16 × 16 chunks with 1 m cells, centered on the origin, is 4096 m wide. It needs a 4.1 km area at scale 1 and a 16.4 km area at scale 0.25. Apply Layers and Apply Foliage check the existing chunks instead.

### Road settings

These settings are the `[geo.roads]` table. All lengths are terrain metres at any scale.

| Control | Field | Default | Range and effect |
|---|---|---|---|
| Grade roads | `enabled` | true | Shape the terrain under roads. Rules see roads in both cases |
| Road width scale | `width_scale` | 1 | 0.25–4. Multiplies the width of roads, tracks, paths and railways, for grading and for rules |
| Road smoothing (m) | `smoothing` | 40 | 0–500. Distance along the road over which its height is averaged. 0 keeps the ground profile |
| Roadside slope (°) | `slope` | 34 | 10–60. Steepest side of cuts and embankments |
| Roadside reach (m) | `reach` | 48 | 0–128. Distance from the road edge beyond which the terrain is unchanged. 0 changes only the road itself |

Only lines of class `road` are graded. Tracks, paths, railways, road areas and bridges affect rules but not heights. A graded road is level from side to side. Its height follows the smoothed ground, and roads that share a point in OSM meet at one height. The open end of a road keeps the height of the ground.

Beside the road the terrain is limited to the roadside slope. In the last quarter of the reach it returns to the original relief. If the height difference is too large for the reach, that last part is steeper than requested. The window and Console then show **Slopes beside roads are steeper than geo.roads.slope at N vertices**. This is a warning, not an error.

Grading has two limits. They apply to the Exact preview and Generate All while Grade roads is on:

- Roads near the grid are divided into profile segments, at most 4,000,000. A segment is about a quarter of the smoothing long, but at least 4 m and at most 16 m. Smoothing up to 64 m therefore reduces their number, and a higher value does not reduce it further. A larger scale or a smaller grid takes in fewer roads.
- Many wide roads close together can exceed the memory limit for one piece of the terrain. The reach and the width scale decide how far each road extends.

### Classes in rules

Layer and foliage rules show two lists when the terrain has an area:

| Control | Field | Default | Effect |
|---|---|---|---|
| Inside | `areas` | [] (everywhere) | The rule works only inside these classes |
| Except | `exclude_areas` | [] (nothing) | The rule does not work inside these classes |
| Area falloff (m) | `area_falloff` | 0 | Layers only, 0–64 terrain metres. The rule fades out over this distance outside the Inside classes, and fades in over it outside the Except classes |

Height, slope, noise and coverage still apply. The width of roads, tracks, paths and railways stays in terrain metres at any scale. Rivers, canals and streams scale with the area. A line is never painted thinner than one cell.

Order matters. In layers a later rule covers earlier ones, so put roads last. In foliage the last matching rule fills the cell. See [Terrain generation](terrain-generation.md#settings-file) for all rule fields.

### Preview

The Draft preview shows the classes in layers but not graded roads, and its roads are at least 16 cells wide. Exact shows the final relief and foliage. Changing rules or road settings does not repeat erosion. Apply Layers and Apply Foliage use the area on the current heights and do not grade roads.

### Errors

Import errors appear in the window and in Console. The file name comes first where one file is at fault.

| Message | What to do |
|---|---|
| `unsupported coordinate system EPSG:…`, `no EPSG code of the coordinate system`, `unsupported units of EPSG:…` | Convert the file with the suggested `gdalwarp` command |
| `… all files must share one system` | Convert all height files to one coordinate system |
| `heights must be in metres`, `band scale is not supported`, `band offset is not supported` | Convert the heights to plain metres |
| `invalid GDAL_METADATA: …` | The metadata in the file is damaged. Export the file again |
| `expected one band`, `expected 16/32 bit integer or 32/64 bit float heights`, `unsupported compression; expected none, Deflate or LZW` | Export the heights in a supported form |
| `strip or tile is larger than 512 MiB` | Save the file with smaller strips or tiles |
| `the files do not cover the area`, `the files have no height data in the area` | Check the center and the files |
| `the files are too detailed for this area; reduce it or their detail` | Use a smaller area or a coarser source |
| `expected an .osm or .osm.pbf file`, `the file is larger than 2 GB; …` | Choose a supported file, or cut the extract |
| `OSM data needs more than 2000 MB of memory; …`, `more than 16000000 points in the area; reduce it` | Cut the extract closer to the area, or import a smaller area |
| `no supported objects in the area` | The OSM file has nothing here and there are no heights. Check the center |
| `… already exists; overwriting it must be confirmed` | Confirm the overwrite, or choose another name |

These errors appear when you preview or generate:

| Message | What to do |
|---|---|
| `geo.path: the terrain needs an area of … m, but the file covers … m; …` | Import a larger area, reduce the grid or increase the scale |
| `base.kind: the geo area has no heights` | Import GeoTIFF files or choose another base |
| `….areas: the geo area has no OSM objects` | Import with an OSM file or clear Inside and Except |
| `….areas: require the geo section` | Select an area |
| `geo.roads: roads near the grid need … profile segments, the limit is 4000000; …` | Increase smoothing up to 64 or the scale, reduce the grid, or turn Grade roads off |
| `geo.roads: too many wide roads in one place; …` | Reduce the reach or the road width scale, or turn Grade roads off |
| `osm.width: expected a positive value up to 60 m` | The `.rvegeo` file has an invalid line width. Import the area again |
| `geo area …`, or the file path with a reason | The file is missing or damaged. With an area selected, all three operations need it, even if nothing uses it |

## Examples

### Minimal: real hills

1. Choose **GameObject → Terrain**, name it `Hills` and save the scene.
2. Select it, open **Terrain Tools → Generate…** and set Grid origin to −4, −4 and size to 8 × 8.
3. Under **Real World Area** press **Import…**, then **Add GeoTIFF…** and select a height file. The center is filled in.
4. Keep Area Size at 2.1 and File in Assets at `Hills.rvegeo`. Press **Import**.
5. Wait for the Exact preview, press **Generate All**, confirm and save.

The saved `Assets/Hills.rveterraingen` is equivalent to this file. Your `base_height` is the lowest point of your area.

```toml
[grid]
origin = [-4, -4]
size = [8, 8]

[geo]
path = "Hills.rvegeo"
base_height = 412.5

[base]
kind = "geo"

[erosion]
strength = 0.1
duration = 0.2
rain = 0.3
thermal = 0.1
```

### Realistic: forest, roads and water around a town

This terrain is 4 × 4 km at full scale. It paints seven surfaces, plants a forest from a generated tree and keeps roads clear.

Put seven tiling PNG textures and a grass picture with transparency under `Assets/textures/`, and create a tree `Assets/trees/oak.rvetree` with [Tree Generator](tree-generator.md). Save this manifest as `Assets/terrain/town.rveterrain`.

```toml
version = 2

[[layers]]
id = 0
name = "Meadow"
albedo = "textures/meadow.png"
[[layers]]
id = 1
name = "Field"
albedo = "textures/field.png"
[[layers]]
id = 2
name = "Forest floor"
albedo = "textures/forest-floor.png"
[[layers]]
id = 3
name = "Mud"
albedo = "textures/mud.png"
[[layers]]
id = 4
name = "Rock"
albedo = "textures/rock.png"
[[layers]]
id = 5
name = "Gravel"
albedo = "textures/gravel.png"
[[layers]]
id = 6
name = "Asphalt"
albedo = "textures/asphalt.png"

[[foliage_types]]
id = 0
name = "Grass"
kind = "card"
texture = "textures/grass-card.png"
density = 4.0
[[foliage_types]]
id = 1
name = "Oak"
kind = "mesh"
model = "trees/oak.rvetree"
density = 0.04
scale = [0.8, 1.2]
max_distance = 1500.0
```

Append the terrain to your scene file and open the scene.

```toml
[[assets]]
path = "/terrain/town.rveterrain"
[[objects]]
id = "town"
static = true
[objects.terrain]
terrain = "/terrain/town.rveterrain"
```

Open **Generate…**, set Grid origin to −8, −8 and size to 16 × 16, and import GeoTIFF and OSM files to `terrain/town.rvegeo` with the town as the center and a 4.1 km area. Save the scene and close the generator window. Then replace `Assets/terrain/town.rveterraingen` with these settings, keeping the `base_height` that the import has written.

```toml
seed = 7

[grid]
origin = [-8, -8]
size = [16, 16]

[geo]
path = "terrain/town.rvegeo"
base_height = 187.0

[geo.roads]
smoothing = 60.0
reach = 64.0

[base]
kind = "geo"
detail = 1.5

[erosion]
strength = 0.1
duration = 0.2
rain = 0.3
thermal = 0.1

# Everything that no later rule covers.
[[layers]]
layer = 0

[[layers]]
layer = 1
areas = ["farmland"]
area_falloff = 3.0

[[layers]]
layer = 2
areas = ["forest", "scrub"]
area_falloff = 6.0

[[layers]]
layer = 3
areas = ["water", "wetland"]
area_falloff = 4.0

[[layers]]
layer = 4
slope = [34.0, 90.0]
slope_falloff = 6.0
exclude_areas = ["water"]

[[layers]]
layer = 5
areas = ["track", "path", "railway", "building"]
area_falloff = 1.0

[[layers]]
layer = 6
areas = ["road"]
area_falloff = 1.0

[[foliage]]
type = 0
density = 200
slope = [0.0, 30.0]
coverage = 0.8
patch_size = 10.0
exclude_areas = ["water", "farmland", "sand", "rock", "building", "road", "track", "path", "railway"]

[[foliage]]
type = 1
density = 255
slope = [0.0, 35.0]
areas = ["forest"]
exclude_areas = ["water", "building", "road", "track", "path", "railway"]
```

Reopen **Generate…**, check the preview around a few roads, then Generate All and save. Oak at density 255 and 0.04 trees per square metre gives about one tree per 25 m². If the steep slope warning appears, inspect the roads on hillsides, then raise the reach or the roadside slope. See [performance advice for forests](../rendering/trees.md#performance).

Agents can do the same with [`terrain_geo_import`](mcp-tools.md#terrain_geo_import).

## Pitfalls

**Relief and scale**

- A 30 m source is smooth. With 1 m cells the ground between samples is interpolated, and the source grid of 22–30 m can show as soft facets on slopes. Use a finer source, or add Detail and a little erosion. Erosion and detail change the real heights.
- A surface model raises forests and towns. Roads through a forest then lie in a trench.
- At a very small scale roads keep their width in terrain metres and cover a much larger part of the map. Parallel roads and junctions merge. Lower the width scale, smoothing and reach, or turn grading off.
- Water is a class for rules only. Riverbeds and lake beds are not carved, and no water surface is created. The sea has no class: paint it with a height rule.

**Roads**

- The steep slope warning usually comes from cuts and embankments in steep hills. Increase the reach or the roadside slope, or reduce smoothing.
- Hairpins and parallel roads at different heights share the narrow ground between them. That ground can be steeper than the roadside slope and is not counted in the warning.
- Smoothing cuts through sharp crests and fills dips. Reduce it if roads cut too deep in hilly land.
- A graded road ends at ground height where a bridge begins, and the ground under the edge of the bridge can change within the reach. Shape bridge approaches with brushes or place your own model.
- Roads that cross without a shared point in the OSM data do not form a junction. Their heights are blended where they meet, which can leave a bump. Fix the source data or use the Smooth brush.
- A road reaches the edge of the terrain without a step, but a neighbouring terrain with its own grid does not continue its profile.
- Foliage rules have no margin beside roads. Tree crowns next to a road can reach over it. Erase the edge with the foliage brush.

**Data and memory**

- Regional extracts contain far more than one area needs. The import reads the file in up to three passes and keeps the data in use in memory. Cut a bounding box around the area first.
- Dense city data adds many objects. More objects make import, preview and generation slower, and dense streets on a large grid can reach the [limits of road grading](#road-settings).
- A terrain has at most eight layer rules, while an area has 14 classes. Combine classes that share a surface in one rule.
- The `.rvegeo` file contains the coordinates of its center and the names of the source files. Consider this before you publish the project.

**Licences**

- You are responsible for the licences of the source data. OSM data requires visible credit to OpenStreetMap contributors in your game, for example in the credits. Height models have their own terms, and many also require credit. Check them before you release.

## See also

[Terrain generation](terrain-generation.md) · [Terrain tools](terrain-tools.md) · [Terrain format](../scenes/terrain.md) · [Tree models](../rendering/trees.md) · [MCP tools](mcp-tools.md#terrain_geo_import)
