//! CPU conversions between `engine-terrain` data and renderer terrain inputs.

use engine_render::{
    TerrainChunkData as RenderTerrainChunkData, TerrainDesc as RenderTerrainDesc,
    TerrainFarChunkData as RenderTerrainFarChunkData, TerrainLayerDesc as RenderTerrainLayerDesc,
    TerrainTileVariation as RenderTerrainTileVariation,
    TerrainVariationProjections as RenderTerrainVariationProjections,
};
use engine_terrain::{
    CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, MAX_TERRAIN_LAYERS, TERRAIN_PALETTE_SIZE, Terrain,
    TerrainChunk, TerrainDesc, TerrainFar, TerrainTileVariation, TerrainVariationProjections,
};
use std::collections::BTreeSet;

/// Decoded RGBA8 image used for a terrain material map.
#[derive(Clone, Copy, Debug)]
pub struct TerrainImage<'a> {
    pub size: [u32; 2],
    pub rgba: &'a [u8],
}

/// Decoded images for one terrain layer, in manifest order.
#[derive(Clone, Copy, Debug)]
pub struct TerrainLayerImages<'a> {
    pub albedo: TerrainImage<'a>,
    pub normal: Option<TerrainImage<'a>>,
    pub height: Option<TerrainImage<'a>>,
}

/// Resampled maps for one terrain layer.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainLayerMap {
    pub cooked: Option<engine_render::CookedLayer>,
    pub albedo: Vec<u8>,
    pub normal: Option<Vec<u8>>,
    pub height: Option<Vec<u8>>,
}

impl TerrainLayerMap {
    /// Only arrays that cannot represent negative Z need the original PNG normal.
    pub fn from_cooked(
        cooked: engine_render::CookedLayer,
        normal: Option<&str>,
        load: impl FnOnce(&str) -> Result<engine_assets::TextureData, String>,
    ) -> Result<Self, String> {
        let normal = if cooked.normal.is_none()
            && let Some(path) = normal
        {
            let t = load(path)?;
            Some(terrain_normal(
                TerrainImage {
                    size: [t.width, t.height],
                    rgba: &t.rgba,
                },
                [cooked.albedo.width(), cooked.albedo.height()],
            )?)
        } else {
            None
        };
        Ok(Self {
            cooked: Some(cooked),
            albedo: Vec::new(),
            height: None,
            normal,
        })
    }
}

/// Terrain maps at a common size, with warnings for source-size mismatches.
#[derive(Clone, Debug, PartialEq)]
pub struct TerrainLayerMaps {
    pub size: [u32; 2],
    pub layers: Vec<TerrainLayerMap>,
    pub warnings: Vec<String>,
}

/// Owned upload buffers for one terrain chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerrainChunkBuffers {
    pub coord: [i32; 2],
    pub heights_q: Vec<i32>,
    pub palette: [u8; TERRAIN_PALETTE_SIZE],
    pub weights: [Vec<u8>; 2],
    pub foliage: Vec<[u8; 2]>,
}

impl TerrainChunkBuffers {
    pub fn render_data(&self) -> RenderTerrainChunkData<'_> {
        RenderTerrainChunkData {
            heights_q: &self.heights_q,
            palette: self.palette,
            weights: [&self.weights[0], &self.weights[1]],
            foliage: &self.foliage,
        }
    }
}

#[cfg(test)]
fn terrain_chunk_data_reference(
    terrain: &Terrain,
    coord: ChunkCoord,
) -> Result<TerrainChunkBuffers, String> {
    let chunk = terrain
        .chunk(coord)
        .ok_or_else(|| format!("terrain chunk {coord} is missing"))?;
    let mut heights_q = Vec::with_capacity((CHUNK_VERTICES + 2) * (CHUNK_VERTICES + 2));
    for z in -1_i64..=CHUNK_CELLS as i64 + 1 {
        for x in -1_i64..=CHUNK_CELLS as i64 + 1 {
            let global_x = i64::from(coord.x) * CHUNK_CELLS as i64 + x;
            let global_z = i64::from(coord.z) * CHUNK_CELLS as i64 + z;
            let local_x = x.clamp(0, CHUNK_CELLS as i64) as usize;
            let local_z = z.clamp(0, CHUNK_CELLS as i64) as usize;
            let height = terrain
                .height_q_at(global_x, global_z)
                .or_else(|| chunk.height_q(local_x, local_z))
                .ok_or_else(|| format!("terrain chunk {coord} has no height at ({x}, {z})"))?;
            heights_q.push(
                i32::try_from(height)
                    .map_err(|_| format!("terrain height {height} exceeds i32"))?,
            );
        }
    }

    let palette = std::array::from_fn(|slot| {
        let layer_id = chunk.palette()[slot];
        if layer_id == u8::MAX {
            u8::MAX
        } else {
            terrain
                .desc()
                .layers
                .iter()
                .position(|layer| layer.id == layer_id)
                .expect("chunk palette references a declared layer") as u8
        }
    });
    let mut weights = [
        vec![0_u8; CHUNK_VERTICES * CHUNK_VERTICES * 4],
        vec![0_u8; CHUNK_VERTICES * CHUNK_VERTICES * 4],
    ];
    for z in 0..CHUNK_VERTICES {
        for x in 0..CHUNK_VERTICES {
            let vertex = z * CHUNK_VERTICES + x;
            for slot in 0..TERRAIN_PALETTE_SIZE {
                let layer_id = chunk.palette()[slot];
                let value = if layer_id == u8::MAX {
                    0
                } else {
                    chunk.layer_weight(x, z, layer_id).unwrap_or(0)
                };
                let map = slot / 4;
                let channel = slot % 4;
                weights[map][vertex * 4 + channel] = value;
            }
        }
    }
    Ok(TerrainChunkBuffers {
        coord: [coord.x, coord.z],
        heights_q,
        palette,
        weights,
        foliage: (0..CHUNK_CELLS)
            .flat_map(|z| {
                (0..CHUNK_CELLS).map(move |x| {
                    let cell = chunk.foliage_at(x, z).unwrap();
                    [
                        cell.type_id,
                        if cell.type_id == 255 { 0 } else { cell.density },
                    ]
                })
            })
            .collect(),
    })
}

/// Converts one CPU chunk to the renderer's bordered height and weight maps.
pub fn terrain_chunk_data(
    terrain: &Terrain,
    coord: ChunkCoord,
) -> Result<TerrainChunkBuffers, String> {
    terrain_chunk_data_from(terrain.desc(), coord, |coord| terrain.chunk(coord))
}

/// Same as [`terrain_chunk_data`] for chunks that are loaded one by one. `source` must return
/// every existing neighbor of `coord`: a missing one is treated as the terrain edge.
pub fn terrain_chunk_data_from<'a>(
    desc: &TerrainDesc,
    coord: ChunkCoord,
    source: impl Fn(ChunkCoord) -> Option<&'a TerrainChunk>,
) -> Result<TerrainChunkBuffers, String> {
    let chunk = source(coord).ok_or_else(|| format!("terrain chunk {coord} is missing"))?;
    // Resolve the nine source chunks once. Seam vertices are equal by the CPU contract.
    let neighbors: [[_; 3]; 3] = std::array::from_fn(|z| {
        std::array::from_fn(|x| {
            coord.x.checked_add(x as i32 - 1).and_then(|cx| {
                coord
                    .z
                    .checked_add(z as i32 - 1)
                    .and_then(|cz| source(ChunkCoord::new(cx, cz)))
            })
        })
    });
    let side = CHUNK_VERTICES + 2;
    let mut heights_q = vec![0; side * side];
    for z in 0..CHUNK_VERTICES {
        let source = &chunk.height_offsets()[z * CHUNK_VERTICES..][..CHUNK_VERTICES];
        let target = &mut heights_q[(z + 1) * side + 1..][..CHUNK_VERTICES];
        for (out, offset) in target.iter_mut().zip(source) {
            let height = i64::from(chunk.base()) + i64::from(*offset);
            *out = i32::try_from(height)
                .map_err(|_| format!("terrain height {height} exceeds i32"))?;
        }
    }
    for row in 0..side {
        let z = row as i64 - 1;
        for column in 0..side {
            if row != 0 && row != side - 1 && column != 0 && column != side - 1 {
                continue;
            }
            let x = column as i64 - 1;
            let mut height = None;
            // At a seam either adjacent source may exist. All loaded copies agree.
            for nx in 0..3 {
                let lx = x - (nx as i64 - 1) * CHUNK_CELLS as i64;
                if !(0..CHUNK_VERTICES as i64).contains(&lx) {
                    continue;
                }
                for (nz, source_row) in neighbors.iter().enumerate() {
                    let lz = z - (nz as i64 - 1) * CHUNK_CELLS as i64;
                    if !(0..CHUNK_VERTICES as i64).contains(&lz) {
                        continue;
                    }
                    if let Some(source) = source_row[nx] {
                        height = Some(
                            i64::from(source.base())
                                + i64::from(
                                    source.height_offsets()
                                        [lz as usize * CHUNK_VERTICES + lx as usize],
                                ),
                        );
                        break;
                    }
                }
                if height.is_some() {
                    break;
                }
            }
            let height = height.unwrap_or_else(|| {
                i64::from(chunk.base())
                    + i64::from(
                        chunk.height_offsets()[z.clamp(0, CHUNK_CELLS as i64) as usize
                            * CHUNK_VERTICES
                            + x.clamp(0, CHUNK_CELLS as i64) as usize],
                    )
            });
            heights_q[row * side + column] = i32::try_from(height)
                .map_err(|_| format!("terrain height {height} exceeds i32"))?;
        }
    }

    let palette = palette_indices(desc, chunk.palette())?;
    let mut weights = [
        vec![0_u8; CHUNK_VERTICES * CHUNK_VERTICES * 4],
        vec![0_u8; CHUNK_VERTICES * CHUNK_VERTICES * 4],
    ];
    for (vertex, values) in chunk.vertex_weights().iter().enumerate() {
        weights[0][vertex * 4..vertex * 4 + 4].copy_from_slice(&values[..4]);
        weights[1][vertex * 4..vertex * 4 + 4].copy_from_slice(&values[4..]);
    }
    Ok(TerrainChunkBuffers {
        coord: [coord.x, coord.z],
        heights_q,
        palette,
        weights,
        foliage: (0..CHUNK_CELLS)
            .flat_map(|z| {
                (0..CHUNK_CELLS).map(move |x| {
                    let cell = chunk.foliage_at(x, z).unwrap();
                    [
                        cell.type_id,
                        if cell.type_id == 255 { 0 } else { cell.density },
                    ]
                })
            })
            .collect(),
    })
}

/// Maps layer ids of a chunk palette to layer indices in the manifest.
fn palette_indices(
    desc: &TerrainDesc,
    palette: &[u8; TERRAIN_PALETTE_SIZE],
) -> Result<[u8; TERRAIN_PALETTE_SIZE], String> {
    let mut indices = [u8::MAX; TERRAIN_PALETTE_SIZE];
    for (index, id) in indices.iter_mut().zip(palette) {
        if *id != u8::MAX {
            *index = desc
                .layers
                .iter()
                .position(|layer| layer.id == *id)
                .ok_or_else(|| format!("terrain chunk uses an undeclared layer {id}"))?
                as u8;
        }
    }
    Ok(indices)
}

/// Borrows the far data of a terrain for [`RenderTerrainDesc::far_chunks`].
pub fn terrain_far_chunk_data<'a>(
    desc: &TerrainDesc,
    far: &'a TerrainFar,
) -> Result<Vec<RenderTerrainFarChunkData<'a>>, String> {
    far.chunks()
        .iter()
        .map(|chunk| {
            Ok(RenderTerrainFarChunkData {
                coord: [chunk.coord().x, chunk.coord().z],
                base: chunk.base(),
                heights: chunk.height_offsets(),
                normals: chunk.normals(),
                palette: palette_indices(desc, chunk.palette())?,
                weights: chunk.vertex_weights(),
            })
        })
        .collect()
}

/// Pin the same material means as the renderer, for both PNG and cooked arrays.
pub fn terrain_hierarchy<'a, 'i>(
    coverage: &'a engine_terrain::TerrainCoverage<'a>,
    indices: impl IntoIterator<Item = &'i engine_terrain::FarRegionIndex>,
    maps: &TerrainLayerMaps,
) -> Result<engine_terrain::FarHierarchy<'a>, String> {
    let means = terrain_material_means(maps)?;
    engine_terrain::FarHierarchy::new(coverage, indices, &means).map_err(|e| e.to_string())
}
pub fn terrain_material_means(maps: &TerrainLayerMaps) -> Result<Vec<[f32; 3]>, String> {
    maps.layers
        .iter()
        .map(|layer| {
            let [r, g, b, _] = match &layer.cooked {
                Some(c) => c.mean,
                None => {
                    engine_render::average_srgb_rgba8(&layer.albedo).map_err(|e| e.to_string())?
                }
            };
            Ok::<_, String>([r, g, b])
        })
        .collect()
}

pub fn terrain_hierarchy_config(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    budget: engine_render::TerrainHierarchyBudget,
) -> engine_render::TerrainHierarchyConfig {
    let desc = hierarchy.description();
    engine_render::TerrainHierarchyConfig {
        revision: hierarchy.revision().clone(),
        steps: [desc.cell_size, desc.height_step],
        materials: hierarchy.materials().to_vec(),
        budget,
    }
}

fn page_data<'a>(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    tile: &'a engine_terrain::FarTile,
) -> Result<engine_render::TerrainPageData<'a>, String> {
    if !std::sync::Arc::ptr_eq(tile.revision(), hierarchy.revision()) {
        return Err("foreign far tile".into());
    }
    let key = tile.key();
    let leaf = if let Some(chunk) = tile.leaf() {
        Some(RenderTerrainFarChunkData {
            coord: [key.x, key.z],
            base: chunk.base(),
            heights: chunk.height_offsets(),
            normals: chunk.normals(),
            palette: palette_indices(hierarchy.description(), chunk.palette())?,
            weights: chunk.vertex_weights(),
        })
    } else {
        None
    };
    Ok(engine_render::TerrainPageData {
        revision: tile.revision(),
        key: engine_render::TerrainPageKey {
            level: key.level,
            coord: [key.x, key.z],
        },
        rows: tile.rows(),
        range: tile.height_range_q(),
        heights: tile.heights(),
        normals: tile.normals(),
        rgba: tile.rgba(),
        leaf,
    })
}

/// Worker-side conversion. No renderer or traversal of the manifest is needed.
pub fn prepare_terrain_page(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    tile: &engine_terrain::FarTile,
    format: &std::sync::Arc<engine_render::TerrainChunkFormat>,
) -> Result<engine_render::PreparedTerrainPage, String> {
    engine_render::PreparedTerrainPage::new(format, page_data(hierarchy, tile)?, None)
        .map_err(|e| e.to_string())
}

/// Prepare the L0 and full slot together, checking the exact sources used for
/// border normals, including the diagonal across a region corner.
pub fn prepare_full_terrain_page<'a>(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    tile: &engine_terrain::FarTile,
    format: &std::sync::Arc<engine_render::TerrainChunkFormat>,
    source: impl Fn(ChunkCoord) -> Option<(&'a engine_terrain::FarRegionIndex, &'a TerrainChunk)>,
) -> Result<engine_render::PreparedTerrainPage, String> {
    prepare_checked_terrain_page(hierarchy, tile, format, |n| {
        let (index, chunk) = source(n).ok_or_else(|| format!("missing full source {n}"))?;
        hierarchy
            .validate_full(index, chunk)
            .map_err(|e| e.to_string())?;
        Ok(chunk)
    })
}

/// The editor can have newer versions than any existing RVTF index.
/// Validate the same complete halo against the snapshot's verified sources.
pub fn prepare_snapshot_terrain_page<'a>(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    tile: &engine_terrain::FarTile,
    format: &std::sync::Arc<engine_render::TerrainChunkFormat>,
    source: impl Fn(ChunkCoord) -> Option<&'a TerrainChunk>,
) -> Result<engine_render::PreparedTerrainPage, String> {
    prepare_checked_terrain_page(hierarchy, tile, format, |n| {
        let chunk = source(n).ok_or_else(|| format!("missing full source {n}"))?;
        hierarchy
            .validate_source(chunk)
            .map_err(|e| e.to_string())?;
        Ok(chunk)
    })
}

fn prepare_checked_terrain_page<'a>(
    hierarchy: &engine_terrain::FarHierarchy<'_>,
    tile: &engine_terrain::FarTile,
    format: &std::sync::Arc<engine_render::TerrainChunkFormat>,
    source: impl Fn(ChunkCoord) -> Result<&'a TerrainChunk, String>,
) -> Result<engine_render::PreparedTerrainPage, String> {
    let data = page_data(hierarchy, tile)?;
    let c = tile.leaf().ok_or("expected L0")?.coord();
    let mut halo = std::collections::BTreeMap::new();
    for dx in -1..=1 {
        for dz in -1..=1 {
            let n = ChunkCoord::new(c.x + dx, c.z + dz);
            if hierarchy.contains(n) {
                let chunk = source(n)?;
                if chunk.coord() != n {
                    return Err("wrong halo source".into());
                }
                halo.insert(n, chunk);
            }
        }
    }
    hierarchy
        .description()
        .validate_seams(&halo)
        .map_err(|e| e.to_string())?;
    let buffers = terrain_chunk_data_from(hierarchy.description(), c, |n| halo.get(&n).copied())?;
    let full = engine_render::PreparedTerrainChunk::new(format, [c.x, c.z], &buffers.render_data())
        .map_err(|e| e.to_string())?;
    engine_render::PreparedTerrainPage::new(format, data, Some(full)).map_err(|e| e.to_string())
}

/// Returns changed chunks and loaded neighbors whose height borders need republishing.
pub fn terrain_publish_group(terrain: &Terrain, changed: &[ChunkCoord]) -> Vec<ChunkCoord> {
    let mut group = BTreeSet::new();
    for coord in changed {
        if terrain.chunk(*coord).is_some() {
            group.insert(*coord);
        }
        for z in -1..=1 {
            for x in -1..=1 {
                if let (Some(x), Some(z)) = (coord.x.checked_add(x), coord.z.checked_add(z)) {
                    let neighbor = ChunkCoord::new(x, z);
                    if terrain.chunk(neighbor).is_some() {
                        group.insert(neighbor);
                    }
                }
            }
        }
    }
    group.into_iter().collect()
}

/// Selects loaded chunks whose upload data intersects changed height/weight regions.
/// Rectangles use global grid coordinates and exclusive maxima. Cell maps use the weights list.
pub fn terrain_publish_regions(
    terrain: &Terrain,
    heights: impl IntoIterator<Item = engine_terrain::GridRect>,
    weights: impl IntoIterator<Item = ChunkCoord>,
) -> Vec<ChunkCoord> {
    let mut group: BTreeSet<_> = weights
        .into_iter()
        .filter(|coord| terrain.chunk(*coord).is_some())
        .collect();
    for rect in heights {
        for &coord in &terrain.desc().chunks {
            let x = i64::from(coord.x) * CHUNK_CELLS as i64;
            let z = i64::from(coord.z) * CHUNK_CELLS as i64;
            if rect.min_x <= x + 257
                && rect.max_x > x - 1
                && rect.min_z <= z + 257
                && rect.max_z > z - 1
            {
                group.insert(coord);
            }
        }
    }
    group.into_iter().collect()
}

/// Resamples every decoded layer map to the maximum width and height across all maps.
pub fn terrain_layer_maps(layers: &[TerrainLayerImages<'_>]) -> Result<TerrainLayerMaps, String> {
    if layers.is_empty() {
        return Err("terrain requires at least one decoded layer".to_owned());
    }
    let mut size = [0_u32; 2];
    for layer in layers {
        for image in [Some(layer.albedo), layer.normal, layer.height]
            .into_iter()
            .flatten()
        {
            validate_image(image)?;
            size[0] = size[0].max(image.size[0]);
            size[1] = size[1].max(image.size[1]);
        }
    }

    engine_assets::lit::terrain_map_bytes(size, layers.len(), [false; 3])?;
    let mismatched = layers.iter().any(|layer| {
        [Some(layer.albedo), layer.normal, layer.height]
            .into_iter()
            .flatten()
            .any(|image| image.size != size)
    });
    let mut maps = Vec::with_capacity(layers.len());
    for layer in layers {
        maps.push(TerrainLayerMap {
            cooked: None,
            albedo: resample_rgba(layer.albedo, size, false)?,
            normal: layer
                .normal
                .map(|image| resample_rgba(image, size, true))
                .transpose()?,
            height: layer
                .height
                .map(|image| resample_red(image, size))
                .transpose()?,
        });
    }
    let warnings = mismatched
        .then(|| {
            format!(
                "terrain layer maps have different sizes; resampled to {}x{}",
                size[0], size[1]
            )
        })
        .into_iter()
        .collect();
    Ok(TerrainLayerMaps {
        size,
        layers: maps,
        warnings,
    })
}

/// Maps a validated terrain manifest and decoded maps to renderer descriptor inputs.
///
/// `layer_descs` owns the temporary renderer layer descriptions referenced by the returned value.
/// `far_chunks` stays empty; a streamed terrain sets it from [`terrain_far_chunk_data`].
pub fn terrain_render_desc<'a>(
    desc: &TerrainDesc,
    layer_maps: &'a TerrainLayerMaps,
    chunk_capacity: u32,
    layer_descs: &'a mut Vec<RenderTerrainLayerDesc<'a>>,
) -> Result<RenderTerrainDesc<'a>, String> {
    if desc.layers.len() != layer_maps.layers.len() {
        return Err(format!(
            "terrain has {} manifest layers but {} decoded layers",
            desc.layers.len(),
            layer_maps.layers.len()
        ));
    }
    if desc.layers.len() > MAX_TERRAIN_LAYERS {
        return Err(format!("terrain has more than {MAX_TERRAIN_LAYERS} layers"));
    }
    let settings = desc.render.as_ref().map_or_else(
        || engine_terrain::TerrainRenderSettings::default().resolve(desc.cell_size),
        |settings| settings.resolve(desc.cell_size),
    );
    layer_descs.clear();
    for (manifest_layer, maps) in desc.layers.iter().zip(&layer_maps.layers) {
        layer_descs.push(RenderTerrainLayerDesc {
            size: layer_maps.size,
            cooked: maps.cooked.as_ref(),
            albedo: &maps.albedo,
            normal: maps.normal.as_deref(),
            height: maps.height.as_deref(),
            tiling: manifest_layer.tiling as f32,
            roughness: manifest_layer.roughness,
            variation: render_variation(manifest_layer.variation),
        });
    }
    Ok(RenderTerrainDesc {
        cell_size: desc.cell_size,
        height_step: desc.height_step,
        chunk_capacity,
        lod_base_distance: settings.lod_base_distance,
        height_blend_depth: settings.height_blend_depth,
        triplanar_threshold: settings.triplanar_threshold,
        variation_projections: render_variation_projections(settings.variation_projections),
        layers: layer_descs,
        far_chunks: &[],
        foliage_types: desc.foliage_types.iter().map(render_foliage_type).collect(),
    })
}

fn render_variation(value: TerrainTileVariation) -> RenderTerrainTileVariation {
    match value {
        TerrainTileVariation::Off => RenderTerrainTileVariation::Off,
        TerrainTileVariation::Offset => RenderTerrainTileVariation::Offset,
        TerrainTileVariation::QuarterTurns => RenderTerrainTileVariation::QuarterTurns,
        TerrainTileVariation::Free => RenderTerrainTileVariation::Free,
    }
}

fn render_variation_projections(
    value: TerrainVariationProjections,
) -> RenderTerrainVariationProjections {
    match value {
        TerrainVariationProjections::All => RenderTerrainVariationProjections::All,
        TerrainVariationProjections::TopOnly => RenderTerrainVariationProjections::TopOnly,
    }
}

pub(super) fn validate_image(image: TerrainImage<'_>) -> Result<(), String> {
    if image.size.contains(&0) {
        return Err("terrain layer image dimensions must be positive".to_owned());
    }
    let expected = (image.size[0] as usize)
        .checked_mul(image.size[1] as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "terrain layer image dimensions overflow".to_owned())?;
    if image.rgba.len() != expected {
        return Err(format!(
            "terrain layer image has {} RGBA bytes, expected {expected}",
            image.rgba.len()
        ));
    }
    Ok(())
}

pub fn terrain_normal(image: TerrainImage<'_>, size: [u32; 2]) -> Result<Vec<u8>, String> {
    validate_image(image)?;
    resample_rgba(image, size, true)
}

pub(super) fn resample_rgba(
    image: TerrainImage<'_>,
    target: [u32; 2],
    normalize_normal: bool,
) -> Result<Vec<u8>, String> {
    let byte_count = (target[0] as usize)
        .checked_mul(target[1] as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| "terrain target image dimensions overflow".to_owned())?;
    let mut output = vec![0_u8; byte_count];
    for y in 0..target[1] {
        let (y0, y1, ty) = sample_axis(y, image.size[1], target[1]);
        for x in 0..target[0] {
            let (x0, x1, tx) = sample_axis(x, image.size[0], target[0]);
            let index = (y as usize * target[0] as usize + x as usize) * 4;
            for channel in 0..4 {
                output[index + channel] =
                    bilinear_channel(image, (x0, x1, tx), (y0, y1, ty), channel);
            }
            if normalize_normal {
                normalize_normal_pixel(&mut output[index..index + 4]);
            }
        }
    }
    Ok(output)
}

pub(super) fn resample_red(image: TerrainImage<'_>, target: [u32; 2]) -> Result<Vec<u8>, String> {
    let pixel_count = (target[0] as usize)
        .checked_mul(target[1] as usize)
        .ok_or_else(|| "terrain target image dimensions overflow".to_owned())?;
    let mut output = vec![0_u8; pixel_count];
    for y in 0..target[1] {
        let (y0, y1, ty) = sample_axis(y, image.size[1], target[1]);
        for x in 0..target[0] {
            let (x0, x1, tx) = sample_axis(x, image.size[0], target[0]);
            output[y as usize * target[0] as usize + x as usize] =
                bilinear_channel(image, (x0, x1, tx), (y0, y1, ty), 0);
        }
    }
    Ok(output)
}

fn sample_axis(position: u32, source: u32, target: u32) -> (u32, u32, f32) {
    let source_position = ((position as f32 + 0.5) * source as f32 / target as f32 - 0.5)
        .clamp(0.0, source as f32 - 1.0);
    let low = source_position.floor() as u32;
    (low, (low + 1).min(source - 1), source_position - low as f32)
}

fn bilinear_channel(
    image: TerrainImage<'_>,
    x: (u32, u32, f32),
    y: (u32, u32, f32),
    channel: usize,
) -> u8 {
    let (x0, x1, tx) = x;
    let (y0, y1, ty) = y;
    let sample = |x: u32, y: u32| {
        f32::from(image.rgba[(y as usize * image.size[0] as usize + x as usize) * 4 + channel])
    };
    let top = sample(x0, y0) * (1.0 - tx) + sample(x1, y0) * tx;
    let bottom = sample(x0, y1) * (1.0 - tx) + sample(x1, y1) * tx;
    (top * (1.0 - ty) + bottom * ty).round().clamp(0.0, 255.0) as u8
}

fn normalize_normal_pixel(pixel: &mut [u8]) {
    let x = f32::from(pixel[0]) / 127.5 - 1.0;
    let y = f32::from(pixel[1]) / 127.5 - 1.0;
    let z = f32::from(pixel[2]) / 127.5 - 1.0;
    let length = (x * x + y * y + z * z).sqrt();
    let [x, y, z] = if length > 1e-6 {
        [x / length, y / length, z / length]
    } else {
        [0.0, 0.0, 1.0]
    };
    pixel[0] = ((x * 0.5 + 0.5) * 255.0).round() as u8;
    pixel[1] = ((y * 0.5 + 0.5) * 255.0).round() as u8;
    pixel[2] = ((z * 0.5 + 0.5) * 255.0).round() as u8;
}

fn render_foliage_type(
    t: &engine_terrain::TerrainFoliageType,
) -> engine_render::terrain_foliage::FoliageType {
    use engine_render::terrain_foliage::{FoliageKind, FoliageType};
    FoliageType {
        texture: None,
        mesh_parts: Vec::new(),
        id: t.id,
        kind: t.kind.map(|k| match k {
            engine_terrain::TerrainFoliageKind::Card => FoliageKind::Card,
            engine_terrain::TerrainFoliageKind::Mesh => FoliageKind::Mesh,
        }),
        density: t.density,
        scale: t.scale,
        random_yaw: t.random_yaw,
        align_to_normal: t.align_to_normal,
        max_distance: t.max_distance,
        fade_distance: t.fade_distance,
        casts_shadow: t.casts_shadow,
        wind_bend: t.wind_bend,
        width: t.width,
        height: t.height,
        alpha_cutoff: t.alpha_cutoff,
        billboard_distance: t.billboard_distance,
        billboard: None,
        shadow_parts: Vec::new(),
        local_bounds: if t.kind == Some(engine_terrain::TerrainFoliageKind::Card) {
            [
                [-t.width * 0.5, 0., -t.width * 0.5],
                [t.width * 0.5, t.height, t.width * 0.5],
            ]
        } else {
            [[0.; 3]; 2]
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{
        TerrainImage, TerrainLayerImages, terrain_chunk_data, terrain_chunk_data_from,
        terrain_far_chunk_data, terrain_layer_maps, terrain_publish_group, terrain_render_desc,
    };
    use engine_render::{
        TerrainTileVariation as RenderVariation, TerrainVariationProjections as RenderProjections,
    };
    use engine_terrain::{
        CHUNK_CELLS, CHUNK_VERTICES, ChunkCoord, GridRect, Terrain, TerrainDesc, TerrainLayer,
        TerrainRenderSettings, TerrainTileVariation, TerrainVariationProjections,
        minimum_lod_base_distance,
    };

    fn image(size: [u32; 2], rgba: &[u8]) -> TerrainImage<'_> {
        TerrainImage { size, rgba }
    }

    #[test]
    fn far_data_agrees_with_the_prepared_full_chunks() {
        use engine_render::{PreparedTerrainChunk, TERRAIN_FAR_STEP, TerrainChunkFormat};
        let mut desc = TerrainDesc::new(vec![
            TerrainLayer::new(9, "ground", "ground.png"),
            TerrainLayer::new(4, "rock", "rock.png"),
        ]);
        desc.chunks = vec![
            ChunkCoord::new(-1, 0),
            ChunkCoord::new(0, 0),
            ChunkCoord::new(0, 1),
        ];
        let mut terrain = Terrain::new(desc).unwrap();
        for coord in terrain.desc().chunks.clone() {
            let (x, z) = (i64::from(coord.x) * 256, i64::from(coord.z) * 256);
            let rect = GridRect::new(x, z, x + 257, z + 257);
            let cells = (z..z + 257).flat_map(|z| (x..x + 257).map(move |x| (x, z)));
            let heights: Vec<_> = cells
                .clone()
                .map(|(x, z)| (x as f64 * 0.11).sin() * 14.0 + (z as f64 * 0.07).cos() * 23.0)
                .collect();
            terrain.write_heights_meters(rect, &heights).unwrap();
            let weights: Vec<_> = cells
                .map(|(x, z)| (x * 3 + z).rem_euclid(200) as u8)
                .collect();
            terrain.write_layer_weights(rect, 4, &weights).unwrap();
        }
        let mut builder = engine_terrain::TerrainFarBuilder::new(terrain.desc());
        for (_, chunk) in terrain.chunks() {
            builder.add(chunk, 1).unwrap();
        }
        let far = builder.finish().unwrap();
        let far_chunks = terrain_far_chunk_data(terrain.desc(), &far).unwrap();

        let pixels = [255_u8; 4];
        let maps = terrain_layer_maps(
            &[TerrainLayerImages {
                albedo: image([1, 1], &pixels),
                normal: None,
                height: None,
            }; 2],
        )
        .unwrap();
        let mut layer_descs = Vec::new();
        let render_desc = terrain_render_desc(terrain.desc(), &maps, 3, &mut layer_descs).unwrap();
        let format = std::sync::Arc::new(TerrainChunkFormat::new(&render_desc));
        assert_eq!(far_chunks.len(), 3);
        for far in &far_chunks {
            let coord = ChunkCoord::new(far.coord[0], far.coord[1]);
            let full = terrain_chunk_data_from(terrain.desc(), coord, |coord| terrain.chunk(coord))
                .unwrap();
            assert_eq!(full, terrain_chunk_data(&terrain, coord).unwrap());
            assert_eq!(far.palette, full.palette);
            let prepared =
                PreparedTerrainChunk::new(&format, far.coord, &full.render_data()).unwrap();
            for (index, normal) in far.normals.iter().enumerate() {
                let vertex = [index % 65, index / 65].map(|axis| axis * TERRAIN_FAR_STEP);
                assert_eq!(prepared.normal(vertex), Some(*normal), "{coord} {vertex:?}");
                assert_eq!(
                    far.base + i32::from(far.heights[index]),
                    full.heights_q[(vertex[1] + 1) * 259 + vertex[0] + 1]
                );
                let texel = (vertex[1] * CHUNK_VERTICES + vertex[0]) * 4;
                assert_eq!(far.weights[index][..4], full.weights[0][texel..texel + 4]);
                assert_eq!(far.weights[index][4..], full.weights[1][texel..texel + 4]);
            }
        }
    }

    #[test]
    fn foliage_changes_publish_only_their_chunk() {
        let coord = ChunkCoord::new(-1, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = vec![coord];
        desc.foliage_types
            .push(engine_terrain::TerrainFoliageType::new(0, "grass"));
        let mut terrain = Terrain::new(desc).unwrap();
        let before = terrain_chunk_data(&terrain, coord).unwrap();
        terrain
            .set_foliage(
                -256,
                0,
                engine_terrain::FoliageCell {
                    type_id: 0,
                    density: 200,
                },
            )
            .unwrap();
        let after = terrain_chunk_data(&terrain, coord).unwrap();
        assert_eq!(after.heights_q, before.heights_q);
        assert_eq!(after.weights, before.weights);
        assert_eq!(after.foliage[0], [0, 200]);
        assert_eq!(
            super::terrain_publish_regions(&terrain, [], [coord]),
            [coord]
        );
    }

    #[test]
    fn foliage_surface_matches_terrain_height_at() {
        let coord = ChunkCoord::new(-1, -1);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = vec![coord];
        let mut terrain = Terrain::new(desc).unwrap();
        for (x, z, h) in [
            (-256, -256, 0),
            (-255, -256, 128),
            (-256, -255, 256),
            (-255, -255, 576),
        ] {
            terrain.set_height_q(x, z, h).unwrap();
        }
        for x in [0.01f32, 0.25, 0.5, 0.99] {
            for z in [0.01f32, 0.25, 0.5, 0.99] {
                let expected = terrain
                    .height_at(-256. + f64::from(x), -256. + f64::from(z))
                    .unwrap();
                let actual =
                    engine_render::terrain_foliage::surface([0., 2., 4., 9.], [x, z], 1.).0;
                assert!((f64::from(actual) - expected).abs() < 0.00001);
            }
        }
    }

    #[test]
    fn region_groups_match_changed_uploads() {
        for origin in [0, -2] {
            for missing in [false, true] {
                let center = ChunkCoord::new(origin, origin);
                let mut desc = TerrainDesc::new(vec![
                    TerrainLayer::new(0, "ground", "ground.png"),
                    TerrainLayer::new(1, "paint", "paint.png"),
                ]);
                desc.chunks = (-1..=1)
                    .flat_map(|z| (-1..=1).map(move |x| ChunkCoord::new(origin + x, origin + z)))
                    .filter(|c| !missing || *c == center)
                    .collect();
                let terrain = Terrain::new(desc).unwrap();
                let baseline = terrain
                    .desc()
                    .chunks
                    .iter()
                    .map(|&c| (c, terrain_chunk_data(&terrain, c).unwrap()))
                    .collect::<Vec<_>>();
                for x in [0, 1, 2, 254, 255, 256] {
                    for z in [0, 1, 2, 254, 255, 256] {
                        let gx = i64::from(origin) * 256 + x;
                        let gz = i64::from(origin) * 256 + z;
                        let mut edited = terrain.clone();
                        edited.set_height_q(gx, gz, 10).unwrap();
                        let expected = baseline
                            .iter()
                            .filter_map(|(c, data)| {
                                (*data != terrain_chunk_data(&edited, *c).unwrap()).then_some(*c)
                            })
                            .collect::<std::collections::BTreeSet<_>>();
                        let actual = super::terrain_publish_regions(
                            &edited,
                            [GridRect::new(gx, gz, gx + 1, gz + 1)],
                            [],
                        )
                        .into_iter()
                        .collect::<std::collections::BTreeSet<_>>();
                        assert_eq!(actual, expected, "{origin} {missing} {x} {z}");
                        edited = terrain.clone();
                        edited.set_layer_weight(gx, gz, 1, 128).unwrap();
                        let mut expected = baseline
                            .iter()
                            .filter_map(|(c, data)| {
                                (*data != terrain_chunk_data(&edited, *c).unwrap()).then_some(*c)
                            })
                            .collect::<Vec<_>>();
                        expected.sort();
                        assert_eq!(
                            super::terrain_publish_regions(&edited, [], expected.clone()),
                            expected
                        );
                    }
                }
                assert!(super::terrain_publish_regions(&terrain, [], []).is_empty());
            }
        }
    }

    #[test]
    fn chunk_conversion_keeps_neighbor_borders_and_remaps_palette_indices() {
        let coord = ChunkCoord::new(0, 0);
        let left = ChunkCoord::new(-1, 0);
        let mut desc = TerrainDesc::new(vec![
            TerrainLayer::new(12, "second", "layers/second.png"),
            TerrainLayer::new(4, "first", "layers/first.png"),
        ]);
        desc.chunks = vec![left, coord];
        let mut terrain = Terrain::new(desc).unwrap();
        terrain.set_height_q(-1, 5, 777).unwrap();
        terrain.set_layer_weight(0, 0, 12, 128).unwrap();

        let converted = terrain_chunk_data(&terrain, coord).unwrap();
        assert_eq!(converted.coord, [0, 0]);
        assert_eq!(converted.heights_q.len(), (CHUNK_VERTICES + 2).pow(2));
        assert_eq!(converted.palette[0..2], [1, 0]);
        let border_index = (5 + 1) * (CHUNK_VERTICES + 2);
        assert_eq!(converted.heights_q[border_index], 777);
        assert_eq!(&converted.weights[0][0..4], &[127, 128, 0, 0]);
        assert_eq!(converted.render_data().palette, converted.palette);
    }

    #[test]
    fn chunk_conversion_repeats_edge_border_without_neighbor() {
        let coord = ChunkCoord::new(0, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = vec![coord];
        let mut terrain = Terrain::new(desc).unwrap();
        terrain.set_height_q(0, 5, 321).unwrap();

        let converted = terrain_chunk_data(&terrain, coord).unwrap();
        let row = 5 + 1;
        let border = row * (CHUNK_VERTICES + 2);
        let interior = border + 1;
        assert_eq!(converted.heights_q[border], 321);
        assert_eq!(converted.heights_q[border], converted.heights_q[interior]);
    }

    #[test]
    fn missing_chunk_conversion_has_a_coordinate_error() {
        let terrain = Terrain::new(TerrainDesc::new(vec![TerrainLayer::new(
            0,
            "ground",
            "layers/ground.png",
        )]))
        .unwrap();
        assert!(
            terrain_chunk_data(&terrain, ChunkCoord::new(2, -3))
                .unwrap_err()
                .contains("(2, -3)")
        );
    }

    #[test]
    fn publish_group_contains_loaded_neighbors_in_coordinate_order() {
        let changed = ChunkCoord::new(0, 0);
        let coords = (-1..=1)
            .flat_map(|z| (-1..=1).map(move |x| ChunkCoord::new(x, z)))
            .collect::<Vec<_>>();
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = coords;
        let terrain = Terrain::new(desc).unwrap();
        let group = terrain_publish_group(&terrain, &[changed]);
        assert_eq!(group.len(), 9);
        assert_eq!(group[0], ChunkCoord::new(-1, -1));
        assert_eq!(group[8], ChunkCoord::new(1, 1));
        assert!(terrain_publish_group(&terrain, &[ChunkCoord::new(4, 4)]).is_empty());
    }

    #[test]
    fn original_arrays_reject_crossed_extents_and_count_repeated_layers() {
        let strip = vec![0; 65536 * 4];
        let layer = |n| TerrainLayerImages {
            albedo: image([n, 1], &strip[..n as usize * 4]),
            normal: Some(image([1, n], &strip[..n as usize * 4])),
            height: None,
        };
        assert!(terrain_layer_maps(&[layer(65536)]).is_err());
        assert!(
            terrain_layer_maps(&[layer(4096), layer(4096), layer(4096)])
                .unwrap_err()
                .contains("512 MiB")
        );
        assert_eq!(terrain_layer_maps(&[layer(2)]).unwrap().size, [2, 2]);
    }

    #[test]
    fn layer_maps_resample_bilinearly_and_extract_height_red_channel() {
        let albedo = [0, 20, 40, 255, 100, 120, 140, 255];
        let normal = [
            255, 255, 128, 255, 255, 255, 128, 255, 255, 255, 128, 255, 255, 255, 128, 255, 255,
            255, 128, 255, 255, 255, 128, 255,
        ];
        let height = [7, 200, 201, 255, 80, 180, 170, 255];
        let layers = [TerrainLayerImages {
            albedo: image([2, 1], &albedo),
            normal: Some(image([3, 2], &normal)),
            height: Some(image([2, 1], &height)),
        }];

        let maps = terrain_layer_maps(&layers).unwrap();
        assert_eq!(maps.size, [3, 2]);
        assert_eq!(maps.warnings.len(), 1);
        assert_eq!(&maps.layers[0].albedo[..4], &[0, 20, 40, 255]);
        assert_eq!(
            maps.layers[0].height.as_ref().unwrap(),
            &[7, 44, 80, 7, 44, 80]
        );
        let normal = maps.layers[0].normal.as_ref().unwrap();
        assert_eq!(normal.len(), 3 * 2 * 4);
        assert!((215..=220).contains(&normal[0]));
        assert!((215..=220).contains(&normal[1]));
        assert_eq!(normal[3], 255);
        let decoded = normal[..3]
            .iter()
            .map(|channel| f32::from(*channel) / 127.5 - 1.0)
            .collect::<Vec<_>>();
        let length = decoded
            .iter()
            .map(|channel| channel * channel)
            .sum::<f32>()
            .sqrt();
        assert!((length - 1.0).abs() < 0.02, "normal length = {length}");
    }

    #[test]
    fn layer_map_inputs_reject_invalid_rgba_buffers() {
        let error = terrain_layer_maps(&[TerrainLayerImages {
            albedo: image([1, 1], &[1, 2, 3]),
            normal: None,
            height: None,
        }])
        .unwrap_err();
        assert!(error.contains("expected 4"), "{error}");
    }

    #[test]
    fn manifest_maps_to_render_settings_and_layer_metadata() {
        let mut grass = TerrainLayer::new(0, "grass", "grass.png");
        grass.tiling = 18.0;
        grass.roughness = 0.65;
        grass.variation = TerrainTileVariation::QuarterTurns;
        let mut desc = TerrainDesc::new(vec![grass]);
        desc.cell_size = 2.0;
        desc.render = Some(TerrainRenderSettings {
            lod_base_distance: Some(minimum_lod_base_distance(2.0) as f32),
            height_blend_depth: Some(0.3),
            triplanar_threshold: Some(0.6),
            variation_projections: Some(TerrainVariationProjections::TopOnly),
        });
        let albedo = [1, 2, 3, 255];
        let maps = terrain_layer_maps(&[TerrainLayerImages {
            albedo: image([1, 1], &albedo),
            normal: None,
            height: None,
        }])
        .unwrap();
        let mut layers = Vec::new();
        let render = terrain_render_desc(&desc, &maps, 9, &mut layers).unwrap();

        assert_eq!(render.cell_size, 2.0);
        assert_eq!(render.height_step, desc.height_step);
        assert_eq!(render.chunk_capacity, 9);
        assert_eq!(
            render.lod_base_distance,
            minimum_lod_base_distance(2.0) as f32
        );
        assert_eq!(render.height_blend_depth, 0.3);
        assert_eq!(render.triplanar_threshold, 0.6);
        assert_eq!(render.variation_projections, RenderProjections::TopOnly);
        assert_eq!(render.layers[0].tiling, 18.0);
        assert_eq!(render.layers[0].roughness, 0.65);
        assert_eq!(render.layers[0].variation, RenderVariation::QuarterTurns);
        assert!(render.layers[0].normal.is_none());
        assert_eq!(render.layers[0].albedo, &albedo);
        assert_eq!(engine_render::TERRAIN_CHUNK_CELLS, CHUNK_CELLS);
    }

    #[test]
    fn chunk_height_conversion_preserves_maximum_renderer_height() {
        let coord = ChunkCoord::new(0, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(0, "ground", "ground.png")]);
        desc.chunks = vec![coord];
        let mut terrain = Terrain::new(desc).unwrap();
        let values = vec![i64::from(i32::MAX); CHUNK_VERTICES * CHUNK_VERTICES];
        terrain
            .write_heights_q(
                GridRect::new(0, 0, CHUNK_CELLS as i64 + 1, CHUNK_CELLS as i64 + 1),
                &values,
            )
            .unwrap();
        let converted = terrain_chunk_data(&terrain, coord).unwrap();
        assert_eq!(converted.heights_q[CHUNK_VERTICES + 1], i32::MAX);
    }

    #[test]
    fn engine_terrain_lod_minimum_matches_renderer_boundary() {
        let renderer_minimum = engine_render::TerrainDesc::default().lod_base_distance;
        for cell_size in [0.25_f32, 1.0, 4.0] {
            let engine_terrain_minimum = minimum_lod_base_distance(f64::from(cell_size)) as f32;
            assert_eq!(engine_terrain_minimum, renderer_minimum * cell_size);
        }
    }
    #[test]
    fn upload_buffers_match_reference_with_fixed_seed() {
        let mut seed = 79_u64;
        for missing in [false, true] {
            let mut desc = TerrainDesc::new(vec![
                TerrainLayer::new(0, "ground", "ground.png"),
                TerrainLayer::new(7, "rock", "rock.png"),
            ]);
            desc.chunks = (-1..=1)
                .flat_map(|z| (-1..=1).map(move |x| ChunkCoord::new(x, z)))
                .filter(|c| !missing || c.x == 0 || c.z == 0)
                .collect();
            let mut terrain = Terrain::new(desc).unwrap();
            let rect = engine_terrain::GridRect::new(-256, -256, 513, 513);
            let values = (0..769 * 769)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    ((seed >> 32) % 3000) as i64 - 1500
                })
                .collect::<Vec<_>>();
            terrain.write_heights_q(rect, &values).unwrap();
            let weights = (0..769 * 769)
                .map(|_| {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    (seed >> 32) as u8
                })
                .collect::<Vec<_>>();
            terrain.write_layer_weights(rect, 7, &weights).unwrap();
            for (&coord, _) in terrain.chunks() {
                assert_eq!(
                    terrain_chunk_data(&terrain, coord),
                    super::terrain_chunk_data_reference(&terrain, coord)
                );
            }
        }
    }
}

#[cfg(test)]
mod hierarchy_tests {
    use super::*;
    use engine_terrain::{FarRegionCoord, FarRegionHeader, TerrainCoverage, TerrainLayer};
    use std::sync::Arc;
    #[test]
    fn terrain_hierarchy_rejects_cross_region_full_seam_between_l0_samples() {
        let a = ChunkCoord::new(-1, 0);
        let b = ChunkCoord::new(0, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(7, "ground", "ground.png")]);
        desc.chunks = vec![a, b];
        let coverage = TerrainCoverage::new(&desc).unwrap();
        let maps = terrain_layer_maps(&[TerrainLayerImages {
            albedo: TerrainImage {
                size: [1; 2],
                rgba: &[255; 4],
            },
            normal: None,
            height: None,
        }])
        .unwrap();
        let mut layers = Vec::new();
        let format = Arc::new(engine_render::TerrainChunkFormat::for_hierarchy(
            &terrain_render_desc(&desc, &maps, 4, &mut layers).unwrap(),
        ));
        // Each provider supplies an internally consistent halo. They disagree at z=2, outside the normal stencil at 0 and 4.
        let region = |c| {
            let r = FarRegionCoord::of(c);
            let chunk = |key: ChunkCoord| {
                let mut chunk = TerrainChunk::new(key, 7).unwrap();
                if c == b {
                    chunk
                        .set_height_q(if key == a { 256 } else { 0 }, 2, 21)
                        .unwrap();
                }
                chunk
            };
            let bytes = coverage.build_region(r, |k| Ok((chunk(k), 5000))).unwrap();
            let header = coverage
                .decode_header(r, bytes.len() as u64, &bytes[..64])
                .unwrap();
            let index = header
                .decode_index(&bytes[64..header.index_range().end as usize])
                .unwrap();
            let frame = bytes[index.entry(c).unwrap().range.start as usize..].to_vec();
            (index, frame, chunk(c))
        };
        let (ia, ba, ca) = region(a);
        let (ib, bb, cb) = region(b);
        let h = terrain_hierarchy(&coverage, [&ia, &ib], &maps).unwrap();
        let pa = h.decode_page(&ia, a, &ba).unwrap();
        let pb = h.decode_page(&ib, b, &bb).unwrap();
        let tile = h.leaf(&pa, |_| Some(&pb)).unwrap();
        h.validate_full(&ia, &ca).unwrap();
        h.validate_full(&ib, &cb).unwrap();
        assert!(
            engine_terrain::TerrainSeams::new(&ca)
                .validate(&engine_terrain::TerrainSeams::new(&cb))
                .is_err()
        );
        assert!(
            prepare_full_terrain_page(&h, &tile, &format, |c| Some(if c == a {
                (&ia, &ca)
            } else {
                (&ib, &cb)
            }))
            .is_err()
        );
    }

    #[test]
    fn terrain_hierarchy_full_checks_every_halo_hash_even_when_own_grid_is_unchanged() {
        let a = ChunkCoord::new(-1, -1);
        let b = ChunkCoord::new(0, 0);
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(7, "test", "a.png")]);
        desc.chunks = vec![a, b];
        let coverage = TerrainCoverage::new(&desc).unwrap();
        let maps = terrain_layer_maps(&[TerrainLayerImages {
            albedo: TerrainImage {
                size: [1; 2],
                rgba: &[255, 80, 50, 255],
            },
            normal: None,
            height: None,
        }])
        .unwrap();
        let mut layers = Vec::new();
        let render = terrain_render_desc(&desc, &maps, 4, &mut layers).unwrap();
        let format = Arc::new(engine_render::TerrainChunkFormat::new(&render));
        let region = |c| {
            let r = FarRegionCoord::of(c);
            let bytes = coverage
                .build_region(r, |key| Ok((TerrainChunk::new(key, 7)?, 5000)))
                .unwrap();
            let len = bytes.len() as u64;
            let bytes_for =
                |range: std::ops::Range<u64>| &bytes[range.start as usize..range.end as usize];
            let header = coverage
                .decode_header(r, len, bytes_for(FarRegionHeader::range(len).unwrap()))
                .unwrap();
            let index = header
                .decode_index(bytes_for(header.index_range()))
                .unwrap();
            let page = bytes_for(index.entry(c).unwrap().range.clone()).to_vec();
            (index, page)
        };
        let (ia, ba) = region(a);
        let (ib, bb) = region(b);
        let h = terrain_hierarchy(&coverage, [&ia, &ib], &maps).unwrap();
        let pa = h.decode_page(&ia, a, &ba).unwrap();
        let pb = h.decode_page(&ib, b, &bb).unwrap();
        let tile = h.leaf(&pa, |_| Some(&pb)).unwrap();
        let ca = TerrainChunk::new(a, 7).unwrap();
        let cb = TerrainChunk::new(b, 7).unwrap();
        let valid = prepare_full_terrain_page(&h, &tile, &format, |c| {
            Some(if c == a { (&ia, &ca) } else { (&ib, &cb) })
        })
        .unwrap();
        assert!(
            valid.memory_bytes()
                > prepare_terrain_page(&h, &tile, &format)
                    .unwrap()
                    .memory_bytes()
        );
        assert!(prepare_full_terrain_page(&h, &tile, &format, |_| Some((&ia, &ca))).is_err());
        let mut heights = vec![0; 257 * 257];
        heights[257 * 100 + 100] = 1;
        let changed = |c| {
            TerrainChunk::from_parts(
                c,
                heights.clone(),
                *ca.palette(),
                ca.vertex_weights().to_vec(),
                vec![engine_terrain::FoliageCell::EMPTY; 256 * 256],
            )
            .unwrap()
        };
        let stale_a = changed(a);
        let stale_b = changed(b);
        for (left, right) in [(&stale_a, &cb), (&ca, &stale_b)] {
            assert!(
                prepare_full_terrain_page(&h, &tile, &format, |c| Some(if c == a {
                    (&ia, left)
                } else {
                    (&ib, right)
                }))
                .is_err()
            );
        }
        let mut pinned = engine_terrain::FarHierarchy::begin_snapshot(
            &coverage,
            &terrain_material_means(&maps).unwrap(),
        )
        .unwrap();
        let live = |c| if c == a { &ca } else { &cb };
        let current = pinned
            .source_leaf(
                a,
                None,
                |c| {
                    Ok(engine_terrain::TerrainFarSource {
                        file_len: 5000,
                        content_hash: live(c).content_hash(),
                    })
                },
                |c| Ok(Arc::new(live(c).clone())),
            )
            .unwrap();
        assert!(
            prepare_snapshot_terrain_page(&pinned, &current, &format, |n| Some(live(n))).is_ok()
        );
        assert!(
            prepare_snapshot_terrain_page(&pinned, &current, &format, |n| Some(if n == b {
                &stale_b
            } else {
                &ca
            }))
            .is_err()
        );
        assert!(prepare_snapshot_terrain_page(&pinned, &tile, &format, |n| Some(live(n))).is_err());
        let other = terrain_hierarchy(&coverage, [&ia, &ib], &maps).unwrap();
        assert!(prepare_terrain_page(&other, &tile, &format).is_err());
    }

    #[test]
    fn terrain_hierarchy_full_packs_only_owned_heights_but_keeps_wide_halo() {
        let coords = [ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
        let mut desc = TerrainDesc::new(vec![TerrainLayer::new(7, "rock", "a.png")]);
        desc.chunks = coords.to_vec();
        let chunks = coords.map(|c| {
            let flat = TerrainChunk::new(c, 7).unwrap();
            let mut q = vec![0; 257 * 257];
            for z in 0..257 {
                if c.x == 0 {
                    q[z * 257 + 255] = -40000;
                } else {
                    q[z * 257 + 1] = 40000;
                }
            }
            TerrainChunk::from_parts(
                c,
                q,
                *flat.palette(),
                flat.vertex_weights().to_vec(),
                vec![engine_terrain::FoliageCell::EMPTY; 256 * 256],
            )
            .unwrap()
        });
        let coverage = TerrainCoverage::new(&desc).unwrap();
        let region = FarRegionCoord::of(coords[0]);
        let raw = coverage
            .build_region(region, |c| Ok((chunks[c.x as usize].clone(), 5000)))
            .unwrap();
        let bytes = |r: std::ops::Range<u64>| &raw[r.start as usize..r.end as usize];
        let len = raw.len() as u64;
        let head = coverage
            .decode_header(region, len, bytes(FarRegionHeader::range(len).unwrap()))
            .unwrap();
        let index = head.decode_index(bytes(head.index_range())).unwrap();
        let maps = terrain_layer_maps(&[TerrainLayerImages {
            albedo: TerrainImage {
                size: [1; 2],
                rgba: &[100; 4],
            },
            normal: None,
            height: None,
        }])
        .unwrap();
        let h = terrain_hierarchy(&coverage, [&index], &maps).unwrap();
        let mut layers = Vec::new();
        let render = terrain_render_desc(&desc, &maps, 4, &mut layers).unwrap();
        let legacy = Arc::new(engine_render::TerrainChunkFormat::new(&render));
        let format = Arc::new(engine_render::TerrainChunkFormat::for_hierarchy(&render));
        let pages = coords.map(|c| {
            h.decode_page(&index, c, bytes(index.entry(c).unwrap().range.clone()))
                .unwrap()
        });
        for (i, c) in coords.into_iter().enumerate() {
            let tile = h.leaf(&pages[i], |n| Some(&pages[n.x as usize])).unwrap();
            let source = |n: ChunkCoord| Some((&index, &chunks[n.x as usize]));
            assert!(prepare_full_terrain_page(&h, &tile, &legacy, source).is_err());
            let prepared = prepare_full_terrain_page(&h, &tile, &format, source).unwrap();
            assert!(prepared.memory_bytes() > 257 * 257 * 12);
            assert_eq!(
                tile.height_range_q(),
                if c.x == 0 { [-40000, 0] } else { [0, 40000] }
            );
        }
    }
}
