//! Deterministic CPU reference, scatter ABI and Vulkan resource ownership.
pub mod card;
pub(crate) mod card_gpu;
pub mod cull;
pub(crate) mod cull_gpu;
pub(crate) mod gpu;
pub(crate) mod mesh;
pub(crate) mod mesh_gpu;
pub mod scatter;
pub mod wind;
use crate::terrain::{TerrainHeightRange, TerrainOrigin, terrain_height_pyramid};
use crate::{Frustum, RenderError, TerrainChunkData};

pub const CANDIDATE_BUDGET: u32 = 1_048_576;
pub const LIST_BUDGET: u32 = 4 * CANDIDATE_BUDGET;
/// Metres behind `billboard_distance` in which the billboard replaces the mesh pixel by pixel.
pub const BILLBOARD_BAND: f32 = 10.0;
pub const TILE_CELLS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Wind {
    pub direction: f32,
    pub strength: f32,
    pub gust_strength: f32,
    pub gust_frequency: f32,
}
impl Default for Wind {
    fn default() -> Self {
        Self {
            direction: 0.,
            strength: 0.,
            gust_strength: 0.,
            gust_frequency: 0.5,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FoliageKind {
    Card,
    Mesh,
}
/// Resource bindings remain unresolved until the asset-loading stage. Mesh local bounds
/// must be replaced with the loaded model bounds before enabling its draw pipeline.
#[derive(Clone, Debug, PartialEq)]
pub struct FoliageType {
    /// Card albedo/alpha texture; None uses the renderer white texture.
    pub texture: Option<crate::TextureId>,
    /// One static renderer mesh and standard material per model part.
    pub mesh_parts: Vec<(Option<crate::MeshId>, Option<crate::MaterialId>)>,
    pub id: u8,
    pub kind: Option<FoliageKind>,
    pub density: f32,
    pub scale: [f32; 2],
    pub random_yaw: bool,
    pub align_to_normal: f32,
    pub max_distance: f32,
    pub fade_distance: f32,
    pub casts_shadow: bool,
    pub wind_bend: f32,
    pub width: f32,
    pub height: f32,
    pub alpha_cutoff: f32,
    pub local_bounds: [[f32; 3]; 2],
    /// Distance to the main camera from which mesh instances are billboards; 0 keeps the mesh.
    pub billboard_distance: f32,
    /// Crossed planes in the space of the mesh. Without them the mesh is drawn at any distance.
    pub billboard: Option<(crate::MeshId, crate::MaterialId)>,
    /// Simplified parts that cast the shadows of the mesh in every cascade but the first, whose
    /// texels are smaller than their details. Without them the mesh casts all its shadows.
    pub shadow_parts: Vec<(crate::MeshId, crate::MaterialId)>,
}
/// Whether any resolved type has far lists.
pub(crate) fn has_billboards(types: &[FoliageType]) -> bool {
    types.iter().any(|ty| ty.billboard_distance > 0.0)
}
/// RG8 sentinel is empty irrespective of its stored density. Unknown ids are rejected,
/// including zero-density cells, before an atomic group allocates publication slots.
pub fn validate_map(map: &[[u8; 2]], types: &[FoliageType]) -> Result<(), RenderError> {
    if map.len() != 256 * 256
        || map
            .iter()
            .any(|c| c[0] != 255 && !types.iter().any(|t| t.id == c[0]))
    {
        return Err(RenderError::InvalidTerrain(
            "invalid foliage map or unknown foliage type".into(),
        ));
    }
    Ok(())
}
/// std430, 32 bytes, offsets: position 0, yaw 12, scale 16, normal 20,
/// type_id 24, stable_id 28. Normal uses signed normalized x/z in two i16s,
/// with nonnegative y reconstructed by sqrt(1-x*x-z*z).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Instance {
    pub position: [f32; 3],
    pub yaw: f32,
    pub scale: f32,
    pub normal: u32,
    pub type_id: u32,
    pub stable_id: u32,
}
impl Instance {
    pub fn bytes(self) -> [u8; 32] {
        let words = [
            self.position[0].to_bits(),
            self.position[1].to_bits(),
            self.position[2].to_bits(),
            self.yaw.to_bits(),
            self.scale.to_bits(),
            self.normal,
            self.type_id,
            self.stable_id,
        ];
        let mut bytes = [0; 32];
        for (dst, w) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            dst.copy_from_slice(&w.to_le_bytes());
        }
        bytes
    }
}
fn hash(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846ca68b);
    x ^ (x >> 16)
}
fn unit(x: u32) -> f32 {
    (hash(x) >> 8) as f32 / 16_777_216.
}
fn seed(coord: [i32; 2], cell: usize, type_id: u8) -> u32 {
    let x = coord[0].wrapping_mul(256).wrapping_add((cell % 256) as i32) as u32;
    let z = coord[1].wrapping_mul(256).wrapping_add((cell / 256) as i32) as u32;
    hash(x) ^ hash(z.wrapping_add(0x9e3779b9)) ^ hash(u32::from(type_id))
}
pub fn cell_count(d: u8, density: f32, cell_area: f32, h0: f32) -> u32 {
    let expected = f32::from(d) / 255. * density * cell_area;
    let whole = expected.floor();
    // Keep h0 below one even when adding it to a large integral count would
    // round up in f32 (1024 + the largest hash fraction can become 1025).
    whole as u32 + ((expected - whole) + h0).floor() as u32
}
#[derive(Clone, Debug, PartialEq)]
pub struct Tile {
    pub coord: [i32; 2],
    pub index: u8,
    pub types: [u64; 4],
    pub bounds: [[f32; 3]; 2],
    pub distance_squared: f32,
}
fn rect_distance(bounds: [[f32; 3]; 2], eye: [f32; 3]) -> f32 {
    [0, 2]
        .into_iter()
        .map(|i| (eye[i] - eye[i].clamp(bounds[0][i], bounds[1][i])).powi(2))
        .sum()
}
pub fn radius(ty: &FoliageType, wind: Wind) -> f32 {
    let extent: f32 = (0..3)
        .map(|i| {
            ty.local_bounds[0][i]
                .abs()
                .max(ty.local_bounds[1][i].abs())
                .powi(2)
        })
        .sum();
    let response = ty.wind_bend * wind.strength * (1. + wind.gust_strength);
    let height = if ty.kind == Some(FoliageKind::Mesh) {
        ty.local_bounds[1][1] - ty.local_bounds[0][1]
    } else {
        ty.height
    };
    extent.sqrt() * ty.scale[1] * (1. + ty.align_to_normal)
        + 0.5 * height * ty.scale[1] * response / (1. + response)
}
/// Published chunk input for tile selection. The foliage map stays on the GPU;
/// only its 64 type masks and the height range of each tile are needed here.
#[derive(Clone, Copy)]
pub(crate) struct TileSource<'a> {
    pub coord: [i32; 2],
    pub masks: &'a [[u64; 4]; 64],
    pub height_ranges: &'a [TerrainHeightRange],
}

/// CPU reference convenience wrapper for callers holding complete chunk data.
#[allow(clippy::too_many_arguments)]
pub fn select_tiles(
    chunks: &[([i32; 2], TerrainChunkData<'_>)],
    types: &[FoliageType],
    cell_size: f32,
    height_step: f32,
    origin: [f32; 3],
    eye: [f32; 3],
    wind: Wind,
) -> Vec<Tile> {
    let masks: Vec<_> = chunks.iter().map(|(_, c)| tile_masks(c.foliage)).collect();
    let pyramids: Vec<_> = chunks
        .iter()
        .map(|(_, c)| terrain_height_pyramid(c.heights_q).expect("bordered chunk heights"))
        .collect();
    let sources: Vec<_> = chunks
        .iter()
        .zip(&masks)
        .zip(&pyramids)
        .map(|(((coord, _), masks), pyramid)| TileSource {
            coord: *coord,
            masks,
            height_ranges: pyramid.tile_ranges(),
        })
        .collect();
    select_tiles_from_masks(&sources, types, cell_size, height_step, origin, eye, wind)
}

/// Selects published tiles without reading or retaining the CPU foliage map.
/// Sorting never depends on input chunk iteration order. Heights come from the
/// ranges computed once at publication, so per-frame work never scans vertices.
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_tiles_from_masks(
    chunks: &[TileSource<'_>],
    types: &[FoliageType],
    cell_size: f32,
    height_step: f32,
    origin: impl Into<TerrainOrigin>,
    eye: [f32; 3],
    wind: Wind,
) -> Vec<Tile> {
    let origin = origin.into();
    let mut enabled = [0u64; 4];
    let mut params = [(0f32, 0f32); 256];
    for t in types {
        if t.kind.is_some() && t.density > 0. {
            let id = usize::from(t.id);
            enabled[id / 64] |= 1u64 << (id % 64);
            params[id] = (t.max_distance, radius(t, wind));
        }
    }
    let mut out = Vec::new();
    for chunk in chunks {
        let coord = chunk.coord;
        for index in 0..64 {
            let x0 = index % 8 * 32;
            let z0 = index / 8 * 32;
            let mut mask = [0u64; 4];
            let mut distance = 0f32;
            let mut r = 0f32;
            for word in 0..4 {
                mask[word] = chunk.masks[index][word] & enabled[word];
                let mut remaining = mask[word];
                while remaining != 0 {
                    let id = word * 64 + remaining.trailing_zeros() as usize;
                    remaining &= remaining - 1;
                    distance = distance.max(params[id].0);
                    r = r.max(params[id].1);
                }
            }
            if mask == [0; 4] {
                continue;
            }
            let mut bounds = [[0.; 3]; 2];
            for (axis, start) in [(0, x0), (2, z0)] {
                bounds[0][axis] = origin.at(axis, coord[axis / 2] * 256 + start as i32, cell_size);
                bounds[1][axis] = bounds[0][axis] + 32. * cell_size;
            }
            let d = rect_distance(bounds, eye);
            if d > distance * distance {
                continue;
            }
            let range = chunk.height_ranges[index];
            bounds[0][1] = origin.at(1, range.min_q, height_step);
            bounds[1][1] = origin.at(1, range.max_q, height_step);
            bounds[0] = bounds[0].map(|v| v - r);
            bounds[1] = bounds[1].map(|v| v + r);
            out.push(Tile {
                coord,
                index: index as u8,
                types: mask,
                bounds,
                distance_squared: d,
            });
        }
    }
    out.sort_by(|a, b| {
        a.distance_squared
            .total_cmp(&b.distance_squared)
            .then(a.coord.cmp(&b.coord))
            .then(a.index.cmp(&b.index))
    });
    out
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prefix {
    pub offsets: Vec<u32>,
    pub counts: Vec<u32>,
    pub total: u32,
    pub dropped: u32,
    pub truncated: bool,
}
/// Whole-tile admission. Once a tile fails, all later tiles are discarded.
pub fn candidate_prefix(counts: &[u32], budget: u32) -> Prefix {
    let mut p = Prefix {
        offsets: Vec::new(),
        counts: Vec::new(),
        total: 0,
        dropped: 0,
        truncated: false,
    };
    for &n in counts {
        p.offsets.push(p.total);
        let admitted = if !p.truncated && n <= budget - p.total {
            n
        } else {
            p.truncated = true;
            0
        };
        p.total = p.total.saturating_add(admitted).min(budget);
        p.dropped = p.dropped.saturating_add(n - admitted);
        p.counts.push(admitted);
    }
    p
}
/// Same diagonal and barycentric weights as Terrain::height_at. Heights ordered
/// [00,10,01,11]; normal always points above the surface.
pub fn surface(h: [f32; 4], uv: [f32; 2], cell: f32) -> (f32, [f32; 3]) {
    let [x, z] = uv;
    let (height, dx, dz) = if x >= z {
        (
            h[0] * (1. - x) + h[3] * z + h[1] * (x - z),
            h[1] - h[0],
            h[3] - h[1],
        )
    } else {
        (
            h[0] * (1. - z) + h[2] * (z - x) + h[3] * x,
            h[3] - h[2],
            h[2] - h[0],
        )
    };
    let n = [-dx, cell, -dz];
    let length = n.iter().map(|v| v * v).sum::<f32>().sqrt();
    (height, n.map(|v| v / length))
}
fn cells(tile: &Tile) -> impl Iterator<Item = usize> {
    let x0 = usize::from(tile.index) % 8 * 32;
    let z0 = usize::from(tile.index) / 8 * 32;
    (z0..z0 + 32).flat_map(move |z| (x0..x0 + 32).map(move |x| z * 256 + x))
}
fn count_cell(
    coord: [i32; 2],
    cell: usize,
    map: [u8; 2],
    types: &[FoliageType],
    size: f32,
    origin: TerrainOrigin,
    eye: [f32; 3],
) -> u32 {
    let [id, d] = map;
    let Some(t) = types.iter().find(|t| t.id == id && t.kind.is_some()) else {
        return 0;
    };
    // Conservative cell-distance gate; exact instance sphere distance is tested in cull.
    let x = origin.at(0, coord[0] * 256 + (cell % 256) as i32, size);
    let z = origin.at(2, coord[1] * 256 + (cell / 256) as i32, size);
    let bounds = [[x, 0., z], [x + size, 0., z + size]];
    if rect_distance(bounds, eye) > t.max_distance * t.max_distance {
        return 0;
    }
    cell_count(d, t.density, size * size, unit(seed(coord, cell, id)))
}
pub fn count_tile(
    tile: &Tile,
    chunk: TerrainChunkData<'_>,
    types: &[FoliageType],
    size: f32,
    origin: impl Into<TerrainOrigin>,
    eye: [f32; 3],
) -> u32 {
    let origin = origin.into();
    cells(tile).fold(0u32, |sum, c| {
        sum.saturating_add(count_cell(
            tile.coord,
            c,
            chunk.foliage[c],
            types,
            size,
            origin,
            eye,
        ))
        .min(CANDIDATE_BUDGET)
    })
}
/// Writes only admitted tiles; never allocates the unbounded theoretical candidate set.
#[allow(clippy::too_many_arguments)]
pub fn emit(
    tiles: &[Tile],
    chunks: &[([i32; 2], TerrainChunkData<'_>)],
    types: &[FoliageType],
    prefix: &Prefix,
    size: f32,
    step: f32,
    origin: impl Into<TerrainOrigin>,
    eye: [f32; 3],
) -> Vec<Instance> {
    let origin = origin.into();
    let mut out = Vec::with_capacity(prefix.total as usize);
    for (tile, &admitted) in tiles.iter().zip(&prefix.counts) {
        if admitted == 0 {
            continue;
        }
        let chunk = chunks.iter().find(|c| c.0 == tile.coord).unwrap().1;
        for c in cells(tile) {
            let [id, _] = chunk.foliage[c];
            let n = count_cell(tile.coord, c, chunk.foliage[c], types, size, origin, eye);
            if n == 0 {
                continue;
            }
            let t = types.iter().find(|t| t.id == id).unwrap();
            let s = seed(tile.coord, c, id);
            for i in 0..n {
                out.push(scatter_instance(
                    tile.coord,
                    c,
                    chunk.heights_q,
                    t,
                    s,
                    i,
                    size,
                    step,
                    origin,
                ));
            }
        }
    }
    out
}
#[allow(clippy::too_many_arguments)]
fn scatter_instance(
    coord: [i32; 2],
    c: usize,
    heights: &[i32],
    t: &FoliageType,
    s: u32,
    i: u32,
    size: f32,
    step: f32,
    origin: TerrainOrigin,
) -> Instance {
    let id = t.id;
    let stable_id = hash(s ^ hash(i));
    let uv = [unit(stable_id ^ 1), unit(stable_id ^ 2)];
    let x = c % 256;
    let z = c / 256;
    let a = (z + 1) * 259 + x + 1;
    let h = [
        heights[a],
        heights[a + 1],
        heights[a + 259],
        heights[a + 260],
    ]
    .map(|v| origin.steps(1, v) * step);
    let (y, normal) = surface(h, uv, size);
    let pack = |v: f32| (v.clamp(-1., 1.) * 32767.).round() as i16 as u16 as u32;
    Instance {
        position: [
            origin.base[0] + (origin.steps(0, coord[0] * 256 + x as i32) + uv[0]) * size,
            origin.base[1] + y,
            origin.base[2] + (origin.steps(2, coord[1] * 256 + z as i32) + uv[1]) * size,
        ],
        yaw: if t.random_yaw {
            unit(stable_id ^ 3) * std::f32::consts::TAU
        } else {
            0.
        },
        scale: t.scale[0] + unit(stable_id ^ 4) * (t.scale[1] - t.scale[0]),
        normal: pack(normal[0]) | (pack(normal[2]) << 16),
        type_id: u32::from(id),
        stable_id,
    }
}

/// Keep a bounded, spatially distributed sample only for trees that shed leaves.
pub(crate) fn leaf_sources(
    coord: [i32; 2],
    chunk: TerrainChunkData<'_>,
    types: &[Option<&FoliageType>; 256],
    size: f32,
    step: f32,
) -> Vec<Instance> {
    if types.iter().all(Option::is_none) {
        return Vec::new();
    }
    let mut samples = Vec::new();
    for index in 0..64 {
        let mut count = 0;
        let start = samples.len();
        let tile = Tile {
            coord,
            index,
            types: [0; 4],
            bounds: [[0.; 3]; 2],
            distance_squared: 0.,
        };
        for c in cells(&tile) {
            let [id, d] = chunk.foliage[c];
            let Some(t) = types[id as usize] else {
                continue;
            };
            let s = seed(coord, c, id);
            let n = cell_count(d, t.density, size * size, unit(s));
            for i in 0..n.min(16) {
                count += 1;
                let slot = if count <= 16 {
                    count - 1
                } else {
                    hash(s ^ hash(i)) % count
                };
                if slot >= 16 {
                    continue;
                }
                let instance = scatter_instance(
                    coord,
                    c,
                    chunk.heights_q,
                    t,
                    s,
                    i,
                    size,
                    step,
                    [0.; 3].into(),
                );
                if count <= 16 {
                    samples.push(instance)
                } else {
                    samples[start + slot as usize] = instance
                }
            }
        }
    }
    samples
}

#[derive(Clone, Copy)]
pub struct Pass {
    pub view_projection: [[f32; 4]; 4],
    pub shadow: bool,
    pub light: Option<([f32; 3], f32)>,
}
/// Conservative coarse rejection before traversing an admitted tile range.
pub fn tile_visible(tile: &Tile, types: &[FoliageType], pass: Pass) -> bool {
    if pass.shadow
        && !types
            .iter()
            .any(|t| t.casts_shadow && tile.types[t.id as usize / 64] & (1u64 << (t.id % 64)) != 0)
    {
        return false;
    }
    let center = std::array::from_fn(|i| (tile.bounds[0][i] + tile.bounds[1][i]) * 0.5);
    let r = (0..3)
        .map(|i| ((tile.bounds[1][i] - tile.bounds[0][i]) * 0.5).powi(2))
        .sum::<f32>()
        .sqrt();
    Frustum::from_view_projection(pass.view_projection).intersects_sphere(center, r)
        && pass.light.is_none_or(|(p, range)| {
            (0..3).map(|i| (center[i] - p[i]).powi(2)).sum::<f32>() <= (range + r).powi(2)
        })
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PassRange {
    pub pass: u32,
    /// Billboards instead of meshes.
    pub far: bool,
    pub type_id: u8,
    pub offset: u32,
    pub count: u32,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lists {
    pub indices: Vec<u32>,
    pub ranges: Vec<PassRange>,
    pub dropped: u32,
}
/// Whether a cascade needs the shadow of a sphere: the sphere is swept along the light to the end
/// of the cascade and must reach the view of the first pass. Shaders read the first cascade around
/// a point, so inside the previous cascade the sweep starts at its end. Always true for passes
/// that are not cascades.
fn shadow_reaches_view(position: [f32; 3], radius: f32, passes: &[Pass], index: usize) -> bool {
    let planes = |pass: Pass| Frustum::from_view_projection(pass.view_projection).planes;
    let pass = passes[index];
    let (true, None, Some(cascade), Some(main)) =
        (pass.shadow, pass.light, planes(pass), planes(passes[0]))
    else {
        return true;
    };
    let dot = |a: [f32; 4], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let length = |plane: [f32; 4]| dot(plane, [plane[0], plane[1], plane[2]]).sqrt();
    let distance = |plane: [f32; 4]| (dot(plane, position) + plane[3]) / length(plane);
    let light = [0, 1, 2].map(|axis| cascade[4][axis] / length(cascade[4]));
    let to = distance(cascade[5]).max(0.) + radius;
    // The neighbour texels read by the shadow filter.
    let radius = radius + 0.02 / length(cascade[0]).min(length(cascade[2]));
    let previous = (index > 1).then(|| planes(passes[index - 1])).flatten();
    let from = match previous {
        Some(previous) if previous[..5].iter().all(|&p| distance(p) >= radius) => {
            (distance(previous[5]) - radius).max(0.)
        }
        _ => 0.,
    };
    // A degenerate matrix gives NaN and rejects nothing.
    !main.into_iter().any(|plane| {
        let slope = dot(plane, light) / length(plane);
        distance(plane) + (slope * from).max(slope * to) < -radius
    })
}

/// Pass order is main, cascades, then local layers as supplied by the caller;
/// inside a pass near lists precede the far lists of types with billboards;
/// type order is ascending stable id. Tail overflow preserves the same prefix.
pub fn cull(
    instances: &[Instance],
    types: &[FoliageType],
    passes: &[Pass],
    eye: [f32; 3],
    wind: Wind,
    budget: u32,
) -> Lists {
    let mut out = Lists {
        indices: Vec::new(),
        ranges: Vec::new(),
        dropped: 0,
    };
    let mut ordered: Vec<_> = types.iter().collect();
    ordered.sort_by_key(|t| t.id);
    for (p, pass) in passes.iter().enumerate() {
        let near = ordered.iter().map(|t| (t, false));
        let far = ordered.iter().filter(|t| t.billboard_distance > 0.);
        for (t, far) in near.chain(far.map(|t| (t, true))) {
            let offset = out.indices.len() as u32;
            let r = radius(t, wind);
            for (i, instance) in instances.iter().enumerate() {
                if instance.type_id != u32::from(t.id) || (pass.shadow && !t.casts_shadow) {
                    continue;
                }
                let distance =
                    |a: [f32; 3], b: [f32; 3]| (0..3).map(|j| (a[j] - b[j]).powi(2)).sum::<f32>();
                if !Frustum::from_view_projection(pass.view_projection)
                    .intersects_sphere(instance.position, r)
                    || distance(instance.position, eye) > (t.max_distance + r).powi(2)
                    || pass.light.is_some_and(|(pos, range)| {
                        distance(pos, instance.position) > (range + r).powi(2)
                    })
                    || !shadow_reaches_view(instance.position, r, passes, p)
                {
                    continue;
                }
                // Both forms are in the lists inside the transition.
                let to_eye = distance(instance.position, eye);
                if t.billboard_distance > 0.
                    && if far {
                        to_eye < t.billboard_distance.powi(2)
                    } else {
                        to_eye > (t.billboard_distance + BILLBOARD_BAND).powi(2)
                    }
                {
                    continue;
                }
                if out.indices.len() < (budget as usize) {
                    out.indices.push(i as u32);
                } else {
                    out.dropped = out.dropped.saturating_add(1);
                }
            }
            out.ranges.push(PassRange {
                pass: p as u32,
                far,
                type_id: t.id,
                offset,
                count: out.indices.len() as u32 - offset,
            });
        }
    }
    out
}

pub(crate) fn validate_type(t: &FoliageType) -> Result<(), RenderError> {
    let range = |x: f32, a: f32, b: f32| x.is_finite() && (a..=b).contains(&x);
    if !range(t.density, 0., 64.)
        || !range(t.scale[0], 0.01, 100.)
        || !range(t.scale[1], t.scale[0], 100.)
        || !range(t.align_to_normal, 0., 1.)
        || !range(t.max_distance, 1., 2000.)
        || !range(t.fade_distance, 0., t.max_distance)
        || !range(t.billboard_distance, 0., 2000.)
        || !range(t.wind_bend, 0., 4.)
        || !range(t.alpha_cutoff, 0., 1.)
        || !range(t.width, 0.01, 20.)
        || !range(t.height, 0.01, 20.)
        || (0..3).any(|i| {
            !t.local_bounds[0][i].is_finite()
                || !t.local_bounds[1][i].is_finite()
                || t.local_bounds[0][i] > t.local_bounds[1][i]
        })
    {
        return Err(RenderError::InvalidTerrain(
            "invalid foliage type parameters".into(),
        ));
    }
    Ok(())
}
pub fn tile_masks(map: &[[u8; 2]]) -> [[u64; 4]; 64] {
    let mut masks = [[0u64; 4]; 64];
    for (i, &[id, d]) in map.iter().enumerate() {
        if id != 255 && d != 0 {
            masks[(i / 256 / 32) * 8 + i % 256 / 32][id as usize / 64] |= 1u64 << (id % 64);
        }
    }
    masks
}

#[cfg(test)]
mod tests {
    use super::*;
    pub(super) fn ty(id: u8) -> FoliageType {
        FoliageType {
            texture: None,
            mesh_parts: Vec::new(),
            id,
            kind: Some(FoliageKind::Card),
            density: 1.,
            scale: [1., 1.],
            random_yaw: true,
            align_to_normal: 0.,
            max_distance: 2000.,
            fade_distance: 10.,
            casts_shadow: true,
            wind_bend: 1.,
            width: 1.,
            height: 4.,
            alpha_cutoff: 0.5,
            local_bounds: [[-0.5, 0., -0.5], [0.5, 4., 0.5]],
            billboard_distance: 0.,
            billboard: None,
            shadow_parts: Vec::new(),
        }
    }
    fn chunk<'a>(heights: &'a [i32], map: &'a [[u8; 2]]) -> TerrainChunkData<'a> {
        TerrainChunkData {
            heights_q: heights,
            palette: [255; 8],
            weights: [&[], &[]],
            foliage: map,
        }
    }
    #[test]
    fn published_masks_select_without_map() {
        let heights = [TerrainHeightRange { min_q: 7, max_q: 7 }; 64];
        let mut masks = [[0; 4]; 64];
        masks[0][0] = 1;
        masks[1][1] = 1;
        let mut disabled = ty(64);
        disabled.kind = None;
        let sources = [
            TileSource {
                coord: [1, 0],
                masks: &masks,
                height_ranges: &heights,
            },
            TileSource {
                coord: [0, 0],
                masks: &masks,
                height_ranges: &heights,
            },
        ];
        let types = [ty(0), disabled];
        let selected =
            select_tiles_from_masks(&sources, &types, 1., 2., [0.; 3], [0.; 3], Wind::default());
        assert_eq!(selected.len(), 2);
        assert_eq!(selected[0].coord, [0, 0]);
        assert_eq!(selected[1].coord, [1, 0]);
        assert!(
            selected
                .iter()
                .all(|t| t.index == 0 && t.types == [1, 0, 0, 0])
        );
        let reversed = [sources[1], sources[0]];
        assert_eq!(
            selected,
            select_tiles_from_masks(&reversed, &types, 1., 2., [0.; 3], [0.; 3], Wind::default())
        );
    }

    #[test]
    fn published_ranges_match_per_vertex_bounds() {
        // Rough heights with spikes on an edge shared by two tiles and in the
        // neighbour-only border, which belongs to no tile.
        let mut heights: Vec<i32> = (0..259 * 259)
            .map(|i| (hash(i as u32) % 4001) as i32 - 2000)
            .collect();
        heights[6 * 259 + 33] = 90_000;
        heights[40] = -90_000;
        let map = vec![[0, 255]; 256 * 256];
        let origin = [-3.7, 11.3, 5.1];
        let mut t = ty(0);
        t.max_distance = 60.;
        t.density = 4.;
        let types = [t];
        let (cell, step) = (0.25, 0.013);
        let r = radius(&types[0], Wind::default());
        let tiles = select_tiles(
            &[([-1, 2], chunk(&heights, &map))],
            &types,
            cell,
            step,
            origin,
            [-40., 0., 150.],
            Wind::default(),
        );
        assert_eq!(tiles.len(), 64);
        for tile in &tiles {
            let (x0, z0) = (tile.index as usize % 8 * 32, tile.index as usize / 8 * 32);
            let mut expected = [f32::INFINITY, f32::NEG_INFINITY];
            for z in z0..=z0 + 32 {
                for x in x0..=x0 + 32 {
                    let h = origin[1] + heights[(z + 1) * 259 + x + 1] as f32 * step;
                    expected = [expected[0].min(h), expected[1].max(h)];
                }
            }
            assert_eq!(tile.bounds[0][1].to_bits(), (expected[0] - r).to_bits());
            assert_eq!(tile.bounds[1][1].to_bits(), (expected[1] + r).to_bits());
        }
    }

    #[test]
    fn rejected_masks_do_not_read_heights() {
        let mut masks = [[0; 4]; 64];
        masks[0][0] = 1;
        let sources = [TileSource {
            coord: [10, 10],
            masks: &masks,
            height_ranges: &[],
        }];
        let mut t = ty(0);
        t.max_distance = 1.;
        assert!(
            select_tiles_from_masks(
                &sources,
                &[t.clone()],
                1.,
                1.,
                [0.; 3],
                [0.; 3],
                Wind::default()
            )
            .is_empty()
        );
        t.density = 0.;
        t.max_distance = 2000.;
        assert!(
            select_tiles_from_masks(&sources, &[t], 1., 1., [0.; 3], [0.; 3], Wind::default())
                .is_empty()
        );
        assert!(
            select_tiles_from_masks(&sources, &[], 1., 1., [0.; 3], [0.; 3], Wind::default())
                .is_empty()
        );
    }

    #[test]
    fn count_formula_and_empty_sentinel() {
        for (d, density, area, h, expected) in [
            (0, 64., 16., 0.999, 0),
            (255, 4., 1., 0., 4),
            (127, 4., 1., 0., 1),
            (127, 4., 1., 0.5, 2),
            (255, 1., 0.0625, 0.99, 1),
            (255, 64., 16., 0.999, 1024),
        ] {
            assert_eq!(cell_count(d, density, area, h), expected);
        }
        let map = vec![[255, 255]; 256 * 256];
        assert!(validate_map(&map, &[]).is_ok());
        assert_eq!(tile_masks(&map), [[0; 4]; 64]);
        let mut bad = map;
        bad[0] = [42, 0];
        assert!(validate_map(&bad, &[]).is_err());
        assert!(validate_map(&bad, &[ty(42)]).is_ok());
    }
    #[test]
    fn maximum_counts_saturate_without_candidates() {
        assert_eq!(cell_count(255, 64., 16., 0.999), 1024);
        assert_eq!(cell_count(255, 64., 16., f32::from_bits(0x3f7fffff)), 1024);
        let p = candidate_prefix(&vec![1_048_576; 65_536], CANDIDATE_BUDGET);
        assert_eq!(p.total, CANDIDATE_BUDGET);
        assert_eq!(p.counts[0], CANDIDATE_BUDGET);
        assert!(p.counts[1..].iter().all(|&n| n == 0));
        assert!(p.truncated);
        assert_eq!(p.dropped, u32::MAX);
        let p = candidate_prefix(&[3, 4, 1], 6);
        assert_eq!(p.counts, [3, 0, 0]);
        assert_eq!(p.offsets, [0, 3, 3]);
        assert_eq!(p.dropped, 5);
    }
    #[test]
    fn layout_has_no_padding_and_default_wind_is_still() {
        assert_eq!(size_of::<Instance>(), 32);
        assert_eq!(std::mem::offset_of!(Instance, yaw), 12);
        assert_eq!(std::mem::offset_of!(Instance, normal), 20);
        assert_eq!(std::mem::offset_of!(Instance, type_id), 24);
        assert_eq!(std::mem::offset_of!(Instance, stable_id), 28);
        assert_eq!(Wind::default().strength, 0.);
    }
    #[test]
    fn shedding_sample_matches_scatter_and_is_bounded() {
        let heights = vec![4; 259 * 259];
        let map = vec![[0, 255]; 256 * 256];
        let data = chunk(&heights, &map);
        let mut types = [None; 256];
        assert!(leaf_sources([0, 0], data, &types, 1., 0.5).is_empty());
        let tree = ty(0);
        types[0] = Some(&tree);
        let samples = leaf_sources([0, 0], data, &types, 1., 0.5);
        assert_eq!(samples.len(), 64 * 16);
        let chunks = [([0, 0], data)];
        let types = [tree];
        let tiles = select_tiles(&chunks, &types, 1., 0.5, [0.; 3], [0.; 3], Wind::default());
        let prefix = candidate_prefix(&[1024], 1024);
        let all = emit(
            &tiles[..1],
            &chunks,
            &types,
            &prefix,
            1.,
            0.5,
            [0.; 3],
            [0.; 3],
        );
        assert!(samples[..16].iter().all(|s| all.contains(s)));
    }
    #[test]
    fn scatter_order_and_overflow_are_byte_stable() {
        let heights = vec![0; 259 * 259];
        let mut map = vec![[255, 0]; 256 * 256];
        for z in 0..32 {
            for x in 0..64 {
                map[z * 256 + x] = [(x % 2) as u8, 255];
            }
        }
        let chunks = [([0, 0], chunk(&heights, &map))];
        let types = [ty(0), ty(1)];
        let eye = [0.; 3];
        let tiles = select_tiles(&chunks, &types, 1., 1., [0.; 3], eye, Wind::default());
        assert_eq!(tiles.len(), 2);
        assert_eq!(tiles[0].types[0], 3);
        let counts: Vec<_> = tiles
            .iter()
            .map(|t| count_tile(t, chunks[0].1, &types, 1., [0.; 3], eye))
            .collect();
        let prefix = candidate_prefix(&counts, 1024);
        assert_eq!(prefix.counts, [1024, 0]);
        let a = emit(&tiles, &chunks, &types, &prefix, 1., 1., [0.; 3], eye);
        let b = emit(&tiles, &chunks, &types, &prefix, 1., 1., [0.; 3], eye);
        assert_eq!(a.len(), 1024);
        assert_eq!(
            a.iter().map(|v| v.bytes()).collect::<Vec<_>>(),
            b.iter().map(|v| v.bytes()).collect::<Vec<_>>()
        );
        let pass = Pass {
            view_projection: [[f32::NAN; 4]; 4],
            shadow: false,
            light: None,
        };
        let first = cull(&a, &types, &[pass, pass], eye, Wind::default(), 700);
        let second = cull(
            &b,
            &[ty(1), ty(0)],
            &[pass, pass],
            eye,
            Wind::default(),
            700,
        );
        assert_eq!(first, second);
        assert_eq!(first.indices.len(), 700);
        assert_eq!(
            first.ranges.iter().map(|r| r.count).collect::<Vec<_>>(),
            [512, 188, 0, 0]
        );
        assert_eq!(first.dropped, 1348);
    }
    #[test]
    fn lane_scan_keeps_sequential_cell_order() {
        // Mirrors foliage_count/emit: lanes own consecutive cells and write at an
        // exclusive scan of lane totals. Mixed densities leave empty lanes and cells.
        let lanes = scatter::LOCAL_SIZE as usize;
        let run = scatter::LANE_CELLS as usize;
        let heights: Vec<i32> = (0..259 * 259).map(|i| i % 97).collect();
        let map: Vec<_> = (0..256 * 256u32)
            .map(|i| match hash(i) % 4 {
                0 => [255, 255],
                1 => [1, (hash(i ^ 7) % 256) as u8],
                _ => [0, if i % 256 < 40 { 0 } else { 255 }],
            })
            .collect();
        let mut types = [ty(0), ty(1)];
        types[0].density = 3.3;
        types[1].density = 0.4;
        types[1].max_distance = 20.;
        let (origin, eye) = ([5., 1., -9.], [40., 2., 3.]);
        let data = chunk(&heights, &map);
        let chunks = [([-1, 0], data), ([0, 0], data)];
        let tiles = select_tiles(&chunks, &types, 1., 0.1, origin, eye, Wind::default());
        let counts: Vec<_> = tiles
            .iter()
            .map(|t| count_tile(t, data, &types, 1., origin, eye))
            .collect();
        let prefix = candidate_prefix(&counts, CANDIDATE_BUDGET);
        let expected = emit(&tiles, &chunks, &types, &prefix, 1., 0.1, origin, eye);
        assert!(expected.len() > 10_000);
        let mut order = vec![None; expected.len()];
        for (tile, offset) in tiles.iter().zip(&prefix.offsets) {
            let cells: Vec<_> = cells(tile).collect();
            let count = |c| count_cell(tile.coord, c, map[c], &types, 1., origin.into(), eye);
            let mut scan: Vec<u32> = (0..lanes)
                .map(|lane| cells[lane * run..][..run].iter().map(|&c| count(c)).sum())
                .collect();
            let totals = scan.clone();
            for stride in [1, 2, 4, 8, 16, 32] {
                let previous = scan.clone();
                for lane in stride..lanes {
                    scan[lane] += previous[lane - stride];
                }
            }
            assert_eq!(
                scan[lanes - 1],
                count_tile(tile, data, &types, 1., origin, eye)
            );
            // Lanes have no execution order on the GPU.
            for lane in (0..lanes).rev() {
                let mut output = (offset + scan[lane] - totals[lane]) as usize;
                for &c in &cells[lane * run..][..run] {
                    for i in 0..count(c) {
                        let s = seed(tile.coord, c, map[c][0]);
                        assert_eq!(order[output].replace(hash(s ^ hash(i))), None);
                        output += 1;
                    }
                }
            }
        }
        assert!(
            order
                .iter()
                .zip(&expected)
                .all(|(id, instance)| *id == Some(instance.stable_id))
        );
    }

    #[test]
    fn pass_tile_selection_respects_shadow_types_and_expanded_bounds() {
        let identity = [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ];
        let main = Pass {
            view_projection: identity,
            shadow: false,
            light: None,
        };
        let shadow = Pass {
            shadow: true,
            ..main
        };
        let mut no_shadow = ty(1);
        no_shadow.casts_shadow = false;
        let types = [ty(0), no_shadow];
        let tiles = [
            Tile {
                coord: [0, 0],
                index: 0,
                types: [1, 0, 0, 0],
                bounds: [[0., 0., 0.], [3., 1., 1.]],
                distance_squared: 0.,
            },
            Tile {
                coord: [0, 0],
                index: 1,
                types: [2, 0, 0, 0],
                bounds: [[0., 0., 0.], [1., 1., 1.]],
                distance_squared: 0.,
            },
            Tile {
                coord: [0, 0],
                index: 2,
                types: [1, 0, 0, 0],
                bounds: [[100., 0., 0.], [101., 1., 1.]],
                distance_squared: 0.,
            },
        ];
        assert_eq!(
            cull::select_pass_tiles(&tiles, &types, &[main, shadow]),
            cull::PassTiles {
                offsets: vec![0, 2, 3],
                indices: vec![0, 1, 0],
            }
        );
    }

    #[test]
    fn crowns_survive_main_cascade_point_and_spot_planes() {
        let t = ty(0);
        let instance = Instance {
            position: [2., 0., 0.5],
            yaw: 0.,
            scale: 1.,
            normal: 0,
            type_id: 0,
            stable_id: 1,
        };
        let identity = [
            [1., 0., 0., 0.],
            [0., 1., 0., 0.],
            [0., 0., 1., 0.],
            [0., 0., 0., 1.],
        ];
        let f = Frustum::from_view_projection(identity);
        assert!(!f.intersects_sphere(instance.position, 0.));
        let main = Pass {
            view_projection: identity,
            shadow: false,
            light: None,
        };
        let cascade = Pass {
            shadow: true,
            ..main
        };
        let local = Pass {
            light: Some(([0.; 3], 0.5)),
            ..cascade
        };
        let lists = cull(
            &[instance],
            &[t],
            &[main, cascade, local, local],
            [0.; 3],
            Wind::default(),
            4,
        );
        assert_eq!(lists.indices, [0, 0, 0, 0]);
    }
    fn instance(position: [f32; 3], type_id: u32) -> Instance {
        Instance {
            position,
            yaw: 0.,
            scale: 1.,
            normal: 0,
            type_id,
            stable_id: 1,
        }
    }
    const EVERYWHERE: Pass = Pass {
        view_projection: [[f32::NAN; 4]; 4],
        shadow: false,
        light: None,
    };
    fn listed(lists: &Lists, pass: u32, type_id: u8, far: bool) -> Vec<u32> {
        let range = lists
            .ranges
            .iter()
            .find(|r| (r.pass, r.type_id, r.far) == (pass, type_id, far))
            .unwrap();
        lists.indices[range.offset as usize..(range.offset + range.count) as usize].to_vec()
    }
    #[test]
    fn instances_have_both_forms_only_inside_the_billboard_transition() {
        let mut trees = ty(3);
        trees.billboard_distance = 60.;
        let distances = [0., 59.9, 60., 65., 70., 70.1, 1999.];
        // Listed by the camera, not by the light the pass is drawn for.
        let light = [0., 0., 500.];
        let instances: Vec<_> = distances
            .iter()
            .flat_map(|&x| [instance([x, 0., 0.], 3), instance([x, 0., 0.], 1)])
            .collect();
        let cascade = Pass {
            shadow: true,
            ..EVERYWHERE
        };
        let local = Pass {
            light: Some((light, 5000.)),
            ..cascade
        };
        let passes = [EVERYWHERE, cascade, cascade, cascade, cascade, local];
        let lists = cull(
            &instances,
            &[ty(1), trees.clone()],
            &passes,
            [0.; 3],
            Wind::default(),
            LIST_BUDGET,
        );
        for pass in 0..passes.len() as u32 {
            assert_eq!(listed(&lists, pass, 3, false), [0, 2, 4, 6, 8]);
            assert_eq!(listed(&lists, pass, 3, true), [4, 6, 8, 10, 12]);
            assert_eq!(listed(&lists, pass, 1, false).len(), distances.len());
        }
        // A type without billboards has no second list.
        assert!(lists.ranges.iter().all(|r| !r.far || r.type_id == 3));

        // The far lists follow the near lists of their pass and lose the tail first.
        let short = cull(
            &instances,
            &[ty(1), trees],
            &passes[..1],
            [0.; 3],
            Wind::default(),
            14,
        );
        assert_eq!(listed(&short, 0, 1, false).len(), 7);
        assert_eq!(listed(&short, 0, 3, false).len(), 5);
        assert_eq!(listed(&short, 0, 3, true), [4, 6]);
        assert_eq!(short.dropped, 3);
    }
    #[test]
    fn cascades_keep_every_caster_whose_shadow_is_read_in_the_view() {
        // A camera at the origin that looks along +Z.
        let (near, far) = (0.1, 300.);
        let depth = far / (far - near);
        let main = Pass {
            view_projection: [
                [0.6, 0., 0., 0.],
                [0., 1., 0., 0.],
                [0., 0., depth, 1.],
                [0., 0., -near * depth, 0.],
            ],
            ..EVERYWHERE
        };
        // Orthonormal axes of the light: right, up and the direction of the light.
        let axes = [[0.8, 0.6, 0.], [0., 0., 1.], [0.6, -0.8, 0.]];
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let cascade = |radius: f32| {
            let center = [0., 0., radius * 0.6];
            let [x, y, z] = axes;
            let length = radius + 150.;
            Pass {
                view_projection: [
                    [x[0] / radius, y[0] / radius, z[0] / length, 0.],
                    [x[1] / radius, y[1] / radius, z[1] / length, 0.],
                    [x[2] / radius, y[2] / radius, z[2] / length, 0.],
                    [
                        -dot(x, center) / radius,
                        -dot(y, center) / radius,
                        (150. - dot(z, center)) / length,
                        1.,
                    ],
                ],
                shadow: true,
                light: None,
            }
        };
        let passes = [main, cascade(20.), cascade(60.), cascade(150.)];
        let inside = |pass: Pass, p: [f32; 3]| {
            Frustum::from_view_projection(pass.view_projection).intersects_sphere(p, 0.)
        };
        let radius = 4.;
        let mut state = 1;
        let mut random = |range: f32| {
            state = hash(state);
            (unit(state) * 2. - 1.) * range
        };
        let (mut rejected, mut kept) = (0, 0);
        for _ in 0..4000 {
            let caster = [random(150.), random(60.), random(150.)];
            for index in 1..passes.len() {
                if !Frustum::from_view_projection(passes[index].view_projection)
                    .intersects_sphere(caster, radius)
                {
                    continue;
                }
                if shadow_reaches_view(caster, radius, &passes, index) {
                    kept += 1;
                    continue;
                }
                rejected += 1;
                // No shaded point of the view may read this cascade.
                for _ in 0..200 {
                    let offset = [random(1.), random(1.), random(1.)];
                    if dot(offset, offset) > 1. {
                        continue;
                    }
                    let along = (random(0.5) + 0.5) * 330.;
                    let point: [f32; 3] = std::array::from_fn(|axis| {
                        caster[axis] + offset[axis] * radius + axes[2][axis] * along
                    });
                    let first = (1..passes.len()).find(|&i| inside(passes[i], point));
                    assert!(!inside(main, point) || first != Some(index), "{caster:?}");
                }
            }
        }
        assert!(rejected > 1000 && kept > 1000, "{rejected} {kept}");
        assert!(shadow_reaches_view([-500.; 3], radius, &passes, 0));
    }
    #[test]
    fn surface_matches_both_triangle_planes() {
        let h = [0., 2., 4., 9.];
        for x in [0., 0.1, 0.5, 1.] {
            for z in [0., 0.2, 0.5, 1.] {
                let (height, n) = surface(h, [x, z], 1.);
                let expected = if x >= z {
                    2. * x + 7. * z
                } else {
                    5. * x + 4. * z
                };
                assert!((height - expected).abs() < 1e-5);
                assert!(n[1] > 0.);
                assert!((n.iter().map(|v| v * v).sum::<f32>() - 1.).abs() < 1e-5);
            }
        }
    }
}
