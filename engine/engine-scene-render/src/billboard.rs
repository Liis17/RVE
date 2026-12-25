//! Far billboards of mesh foliage: two orthographic views of the model, drawn on the CPU while its
//! assets are prepared, and the crossed planes that show them.

use crate::foliage::FoliageAssets;
use crate::model::{model_alpha_mode, model_tree_surface};
use engine_assets::{
    Model, ModelAlphaMode, ModelMaterial, ModelMesh, ModelTreeKind, ModelTreeSurface,
    ModelTreeVertex, ModelVertex, TextureData,
};
use engine_files::VirtualPath;
use engine_render::{Material, NormalMipChain, TextureId};
use engine_scene::{MaterialAlphaMode, ShaderSchema};
use engine_terrain::TerrainFoliageType;

/// Texels of one view. The front and the side view lie next to each other in one square texture.
const VIEW: [usize; 2] = [256, 512];
pub const BILLBOARD_SIZE: u32 = 512;
/// Every texel averages a square of samples with this side.
const SAMPLES: usize = 2;
/// Empty texels around the picture keep the views apart under filtering.
const MARGIN: usize = 4;
const ALPHA_CUTOFF: f32 = 0.5;
/// Part of the width of a view behind its surroundings at which a sample is fully shaded, and the
/// light it loses there.
const GAP_DEPTH: f32 = 0.06;
const GAP_SHADE: f32 = 0.7;
/// One leaf card of so many casts a shadow in the coarse cascades. The next two are its size and
/// its shift into the crown relative to a card that covers for all of them.
const SHADOW_LEAVES: usize = 6;
const SHADOW_LEAF_FILL: f32 = 0.7;
const SHADOW_LEAF_SINK: f32 = 0.7;
/// Branches with a smaller share of the surface of the bark cast no shadow there.
const SHADOW_BRANCH: f32 = 0.02;

/// A billboard ready for upload.
#[derive(Debug)]
pub struct Billboard {
    /// Crossed planes in model space, visible from both sides.
    pub mesh: ModelMesh,
    /// sRGB colour with every mip level, base first.
    pub albedo: Vec<u8>,
    pub normals: NormalMipChain,
    /// Simplified shadow casters of the near model, one per part; empty for models other than
    /// generated trees.
    pub shadows: Vec<ModelMesh>,
}

impl Billboard {
    /// The material of the planes with the uploaded `albedo` and `normals`.
    pub fn material(&self, albedo: TextureId, normals: TextureId) -> Material {
        let base = &self.mesh.material;
        Material {
            metallic: base.metallic,
            roughness: base.roughness,
            alpha_mode: model_alpha_mode(base.alpha_mode),
            double_sided: base.double_sided,
            base_color_texture: Some(albedo),
            normal_texture: Some(normals),
            tree: model_tree_surface(base),
            ..Material::default()
        }
    }
}

struct Map<'a> {
    texture: &'a TextureData,
    scale: f32,
}

impl Map<'_> {
    fn sample(&self, uv: [f32; 2]) -> [u8; 4] {
        let texel = |value: f32, size: u32| {
            let value = value * self.scale;
            (((value - value.floor()) * size as f32) as usize).min(size as usize - 1)
        };
        let x = texel(uv[0], self.texture.width);
        let y = texel(uv[1], self.texture.height);
        let index = (y * self.texture.width as usize + x) * 4;
        std::array::from_fn(|channel| self.texture.rgba[index + channel])
    }
}

/// What the picture needs from the material of a part. Normal, occlusion and emissive maps are
/// left out: at the distance of a billboard they are below one pixel.
struct Surface<'a> {
    color: [f32; 3],
    opacity: f32,
    cutoff: Option<f32>,
    metallic: f32,
    roughness: f32,
    albedo: Option<Map<'a>>,
    metallic_roughness: Option<Map<'a>>,
    roughness_map: Option<Map<'a>>,
    metallic_map: Option<Map<'a>>,
    leaves: bool,
}

fn surface<'a>(
    model: &'a Model,
    index: usize,
    ty: &TerrainFoliageType,
    assets: &'a FoliageAssets,
) -> Option<Surface<'a>> {
    let material = &model.meshes[index].material;
    let leaves = material
        .tree
        .is_some_and(|tree| tree.kind == ModelTreeKind::Leaves);
    let Some(path) = ty.materials.get(index) else {
        let map = |texture: Option<usize>| {
            let texture = model.textures.get(texture?)?;
            Some(Map {
                texture,
                scale: 1.0,
            })
        };
        return Some(Surface {
            color: material.base_color,
            opacity: material.opacity,
            cutoff: match material.alpha_mode {
                ModelAlphaMode::Mask { cutoff } => Some(cutoff),
                _ => None,
            },
            metallic: material.metallic,
            roughness: material.roughness,
            albedo: map(material.base_color_texture),
            metallic_roughness: map(material.metallic_roughness_texture),
            roughness_map: None,
            metallic_map: None,
            leaves,
        });
    };
    let path = VirtualPath::parse(path).ok()?;
    let asset = assets.material_assets.get(path.as_str())?.as_ref().ok()?;
    let resolved = asset.resolve(&ShaderSchema::lit());
    let lit = resolved.lit?;
    // Slots follow the Lit schema.
    let map = |slot: usize| {
        let (path, _) = resolved.textures[slot].as_ref()?;
        Some(Map {
            texture: assets.textures.get(path.as_str())?,
            scale: resolved.texture_scales[slot],
        })
    };
    Some(Surface {
        color: lit.base_color,
        opacity: lit.opacity,
        cutoff: (resolved.alpha.mode == MaterialAlphaMode::Mask).then_some(resolved.alpha.cutoff),
        metallic: lit.metallic,
        roughness: lit.roughness,
        albedo: map(0),
        metallic_roughness: map(1),
        roughness_map: map(5),
        metallic_map: map(6),
        leaves,
    })
}

/// Model axes of a view: to the right, and towards the viewer. Up is always +Y.
struct View {
    right: [f32; 3],
    towards: [f32; 3],
}
const FRONT: View = View {
    right: [1.0, 0.0, 0.0],
    towards: [0.0, 0.0, 1.0],
};
const SIDE: View = View {
    right: [0.0, 0.0, -1.0],
    towards: [1.0, 0.0, 0.0],
};

/// `a + b * factor`.
fn sum(a: [f32; 3], b: [f32; 3], factor: f32) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] + b[axis] * factor)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Model-space rectangle covered by a view together with its margin: left, bottom, right, top.
fn view_rect(view: &View, min: [f32; 3], max: [f32; 3]) -> [f32; 4] {
    let ends = [dot(min, view.right), dot(max, view.right)];
    let padded = |low: f32, high: f32, texels: usize| {
        // A flat model still needs an area to be drawn on.
        let half = ((high - low) * 0.5).max(1e-3);
        let center = (low + high) * 0.5;
        let half = half * texels as f32 / (texels - 2 * MARGIN) as f32;
        [center - half, center + half]
    };
    let [left, right] = padded(ends[0].min(ends[1]), ends[0].max(ends[1]), VIEW[0]);
    let [bottom, top] = padded(min[1], max[1], VIEW[1]);
    [left, bottom, right, top]
}

#[derive(Clone, Copy, Default)]
struct Texel {
    /// Linear colour multiplied by alpha.
    color: [f32; 3],
    normal: [f32; 3],
    alpha: f32,
}

impl Texel {
    fn add(&mut self, other: &Self) {
        for axis in 0..3 {
            self.color[axis] += other.color[axis];
            self.normal[axis] += other.normal[axis];
        }
        self.alpha += other.alpha;
    }

    fn scale(&mut self, factor: f32) {
        self.color = self.color.map(|value| value * factor);
        self.normal = self.normal.map(|value| value * factor);
        self.alpha *= factor;
    }
}

struct Picture {
    texels: Vec<Texel>,
    /// Sums over covered samples: metallic, roughness, count.
    material: [f32; 3],
}

fn srgb_to_linear() -> [f32; 256] {
    std::array::from_fn(|value| {
        let value = value as f32 / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    })
}

fn linear_to_srgb(value: f32) -> u8 {
    let value = value.clamp(0.0, 1.0);
    let encoded = if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    };
    (encoded * 255.0).round() as u8
}

/// Orthographic picture of the nearest surfaces, `VIEW` texels, top row first.
fn draw(model: &Model, surfaces: &[Surface<'_>], view: &View, rect: [f32; 4]) -> Picture {
    let (width, height) = (VIEW[0] * SAMPLES, VIEW[1] * SAMPLES);
    let linear = srgb_to_linear();
    let mut depths = vec![f32::NEG_INFINITY; width * height];
    let mut samples = vec![Texel::default(); width * height];
    let mut materials = vec![[0.0f32; 2]; width * height];
    for (mesh, surface) in model.meshes.iter().zip(surfaces) {
        let tint = |index: usize| {
            mesh.tree
                .as_ref()
                .map_or([1.0; 3], |tree| tree[index].color)
        };
        for triangle in mesh.indices.as_chunks::<3>().0 {
            let ids = triangle.map(|index| index as usize);
            let vertices = ids.map(|index| &mesh.vertices[index]);
            let tints = ids.map(tint);
            let points = vertices.map(|vertex| {
                [
                    (dot(vertex.position, view.right) - rect[0]) / (rect[2] - rect[0])
                        * width as f32,
                    (rect[3] - vertex.position[1]) / (rect[3] - rect[1]) * height as f32,
                    dot(vertex.position, view.towards),
                ]
            });
            let edge = |a: [f32; 3], b: [f32; 3], x: f32, y: f32| {
                (b[0] - a[0]) * (y - a[1]) - (b[1] - a[1]) * (x - a[0])
            };
            let area = edge(points[0], points[1], points[2][0], points[2][1]);
            if area == 0.0 || !area.is_finite() {
                continue;
            }
            // Rows go down, so a triangle that faces the viewer has a negative area. Leaves keep
            // the normal of the crown on both sides, other surfaces turn it, as their shaders do.
            let flip = if area > 0.0 && !surface.leaves {
                -1.0
            } else {
                1.0
            };
            let span = |axis: usize, size: usize| {
                let low = points.iter().map(|p| p[axis]).fold(f32::INFINITY, f32::min);
                let high = points.iter().map(|p| p[axis]).fold(0.0, f32::max);
                let end = ((high + 0.5).floor() as usize).min(size);
                ((low + 0.5).floor().max(0.0) as usize)..end
            };
            for y in span(1, height) {
                for x in span(0, width) {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let weights = [
                        edge(points[1], points[2], px, py) / area,
                        edge(points[2], points[0], px, py) / area,
                        edge(points[0], points[1], px, py) / area,
                    ];
                    if weights.iter().any(|&weight| weight < 0.0) {
                        continue;
                    }
                    let mix = |values: [f32; 3]| dot(values, weights);
                    let depth = mix(points.map(|point| point[2]));
                    let index = y * width + x;
                    if depth <= depths[index] {
                        continue;
                    }
                    let uv = [0, 1].map(|axis| mix(vertices.map(|vertex| vertex.uv[axis])));
                    let sample =
                        |map: &Option<Map<'_>>| map.as_ref().map_or([255; 4], |map| map.sample(uv));
                    let albedo = sample(&surface.albedo);
                    if surface.cutoff.is_some_and(|cutoff| {
                        f32::from(albedo[3]) / 255.0 * surface.opacity < cutoff
                    }) {
                        continue;
                    }
                    depths[index] = depth;
                    samples[index] = Texel {
                        color: std::array::from_fn(|axis| {
                            linear[usize::from(albedo[axis])]
                                * surface.color[axis]
                                * mix(tints.map(|tint| tint[axis]))
                        }),
                        normal: std::array::from_fn(|axis| {
                            flip * mix(vertices.map(|vertex| vertex.normal[axis]))
                        }),
                        alpha: 1.0,
                    };
                    let packed = sample(&surface.metallic_roughness);
                    let channel = |value: u8| f32::from(value) / 255.0;
                    materials[index] = [
                        surface.metallic
                            * channel(packed[2])
                            * channel(sample(&surface.metallic_map)[0]),
                        surface.roughness
                            * channel(packed[1])
                            * channel(sample(&surface.roughness_map)[0]),
                    ];
                }
            }
        }
    }
    shade_gaps(&mut samples, &depths, [width, height], rect[2] - rect[0]);
    let mut material = [0.0; 3];
    for (sample, [metallic, roughness]) in samples.iter().zip(materials) {
        material[0] += metallic;
        material[1] += roughness;
        material[2] += sample.alpha;
    }
    Picture {
        texels: halve_by(&samples, [width, height], SAMPLES),
        material,
    }
}

/// Darkens samples behind their surroundings. The planes are flat, so the shadows that leaves cast
/// into the gaps of a crown have to be in the picture.
fn shade_gaps(samples: &mut [Texel], depths: &[f32], [width, height]: [usize; 2], extent: f32) {
    const BLOCK: usize = 16;
    let columns = width / BLOCK;
    let mut blocks = vec![[0.0f32; 2]; columns * (height / BLOCK)];
    for (index, depth) in depths.iter().enumerate().filter(|(_, d)| d.is_finite()) {
        let block = &mut blocks[index / width / BLOCK * columns + index % width / BLOCK];
        block[0] += depth;
        block[1] += 1.0;
    }
    for (index, sample) in samples.iter_mut().enumerate() {
        if sample.alpha == 0.0 {
            continue;
        }
        // Average depth around the sample, bilinear between the centres of the blocks.
        let axis = |position: usize, count: usize| {
            let position = (position as f32 + 0.5) / BLOCK as f32 - 0.5;
            let low = position.floor();
            let clamped = |value: f32| (value.max(0.0) as usize).min(count - 1);
            [
                (clamped(low), 1.0 - (position - low)),
                (clamped(low + 1.0), position - low),
            ]
        };
        let mut sum = [0.0f32; 2];
        for (row, row_weight) in axis(index / width, height / BLOCK) {
            for (column, column_weight) in axis(index % width, columns) {
                let block = blocks[row * columns + column];
                sum[0] += block[0] * row_weight * column_weight;
                sum[1] += block[1] * row_weight * column_weight;
            }
        }
        let behind = (sum[0] / sum[1] - depths[index]) / (extent * GAP_DEPTH);
        let light = 1.0 - GAP_SHADE * behind.clamp(0.0, 1.0);
        sample.color = sample.color.map(|value| value * light);
    }
}

/// Box filter by a whole factor; the last row or column of one texel is kept.
fn halve_by(source: &[Texel], size: [usize; 2], factor: usize) -> Vec<Texel> {
    let steps = size.map(|side| factor.min(side));
    let mut out = Vec::with_capacity(source.len() / (steps[0] * steps[1]));
    for y in 0..size[1] / steps[1] {
        for x in 0..size[0] / steps[0] {
            let mut sum = Texel::default();
            for row in 0..steps[1] {
                for column in 0..steps[0] {
                    sum.add(&source[(y * steps[1] + row) * size[0] + x * steps[0] + column]);
                }
            }
            sum.scale(1.0 / (steps[0] * steps[1]) as f32);
            out.push(sum);
        }
    }
    out
}

/// Alpha factor after which the cutoff keeps `coverage` of the area of a level. Without it the
/// averaged gaps between leaves would dissolve the crown with distance.
fn coverage_scale(texels: &[Texel], coverage: f32) -> f32 {
    let mut alphas: Vec<f32> = texels.iter().map(|texel| texel.alpha).collect();
    alphas.sort_by(|a, b| b.total_cmp(a));
    let kept = ((coverage * alphas.len() as f32).round() as usize).clamp(1, alphas.len());
    let next = alphas.get(kept).copied().unwrap_or(0.0);
    let threshold = ((alphas[kept - 1] + next) * 0.5).max(1e-4);
    ALPHA_CUTOFF / threshold
}

/// All mip levels of one view with colour and normals continued into empty texels, so that
/// filtering at the outline mixes no black, and with the coverage of the base level.
fn view_levels(base: Vec<Texel>) -> Vec<Vec<Texel>> {
    let coverage = base.iter().map(|texel| texel.alpha).sum::<f32>() / base.len() as f32;
    let mut sizes = vec![VIEW];
    let mut levels = vec![base];
    while sizes.last().unwrap()[0] > 1 {
        let size = *sizes.last().unwrap();
        levels.push(halve_by(levels.last().unwrap(), size, 2));
        sizes.push([size[0] / 2, size[1] / 2]);
    }
    for level in (0..levels.len()).rev() {
        let (current, coarser) = levels.split_at_mut(level + 1);
        let current = &mut current[level];
        let scale = coverage_scale(current, coverage);
        let width = sizes[level][0];
        for (index, texel) in current.iter_mut().enumerate() {
            if texel.alpha > 0.0 {
                let alpha = texel.alpha;
                texel.scale(1.0 / alpha);
                texel.alpha = (alpha * scale).min(1.0);
            } else if let Some(parent) = coarser.first() {
                *texel = Texel {
                    alpha: 0.0,
                    ..parent[index / width / 2 * (width / 2) + index % width / 2]
                };
            }
        }
    }
    levels
}

fn encode_normal(normal: [f32; 3], view: &View) -> [u8; 4] {
    let length = dot(normal, normal).sqrt();
    let local = if length > 1e-6 {
        [
            dot(normal, view.right),
            normal[1],
            dot(normal, view.towards),
        ]
        .map(|v| v / length)
    } else {
        [0.0, 0.0, 1.0]
    };
    let [x, y, z] = local.map(|value| ((value * 0.5 + 0.5) * 255.0).round() as u8);
    [x, y, z, 255]
}

/// Draws the billboard of a type whose assets are prepared. `None` if nothing of the model is
/// visible; the mesh is then drawn at any distance.
pub fn bake_billboard(ty: &TerrainFoliageType, assets: &FoliageAssets) -> Option<Billboard> {
    let path = VirtualPath::parse(ty.model.as_deref()?).ok()?;
    let model = assets.models.get(path.as_str())?;
    let (min, max) = model.bounds()?;
    let surfaces: Vec<_> = (0..model.meshes.len())
        .map(|index| surface(model, index, ty, assets))
        .collect::<Option<_>>()?;
    let views = [FRONT, SIDE];
    let rects = [&views[0], &views[1]].map(|view| view_rect(view, min, max));
    let pictures = std::thread::scope(|scope| {
        let side = scope.spawn(|| draw(model, &surfaces, &views[1], rects[1]));
        let front = draw(model, &surfaces, &views[0], rects[0]);
        [front, side.join().expect("billboard view")]
    });
    let material: [f32; 3] =
        std::array::from_fn(|axis| pictures[0].material[axis] + pictures[1].material[axis]);
    if material[2] == 0.0 {
        return None;
    }
    let levels = pictures.map(|picture| view_levels(picture.texels));
    let mut albedo = Vec::new();
    for (level, (front, side)) in levels[0].iter().zip(&levels[1]).enumerate() {
        let width = VIEW[0] >> level;
        for (front, side) in front.chunks(width).zip(side.chunks(width)) {
            for texel in front.iter().chain(side) {
                albedo.extend(texel.color.map(linear_to_srgb));
                albedo.push((texel.alpha * 255.0).round() as u8);
            }
        }
    }
    // The smallest level is one texel for both views.
    let last = albedo.len() - 16;
    let average = std::array::from_fn::<u8, 4, _>(|c| {
        ((0..4)
            .map(|t| u32::from(albedo[last + t * 4 + c]))
            .sum::<u32>()
            / 4) as u8
    });
    albedo.extend(average);
    let mut normals = Vec::with_capacity(VIEW[0] * 2 * VIEW[1] * 4);
    for (front, side) in levels[0][0]
        .chunks(VIEW[0])
        .zip(levels[1][0].chunks(VIEW[0]))
    {
        for (view, row) in views.iter().zip([front, side]) {
            for texel in row {
                normals.extend(encode_normal(texel.normal, view));
            }
        }
    }
    Some(Billboard {
        mesh: planes(
            model,
            [min, max],
            &views,
            rects,
            [material[0] / material[2], material[1] / material[2]],
        ),
        albedo,
        normals: NormalMipChain::build(BILLBOARD_SIZE, BILLBOARD_SIZE, &normals).ok()?,
        shadows: shadow_casters(model).unwrap_or_default(),
    })
}

/// Shadow casters for the coarse cascades: `None` unless every part belongs to a generated tree.
fn shadow_casters(model: &Model) -> Option<Vec<ModelMesh>> {
    model.meshes.iter().map(shadow_caster).collect()
}

/// A part of a tree with far fewer triangles and nearly the same shadow. It is drawn without
/// textures, so leaf cards are cut down to the area of the leaf in their picture.
fn shadow_caster(mesh: &ModelMesh) -> Option<ModelMesh> {
    let tree = mesh.tree.as_ref()?;
    let leaves = mesh.material.tree?.kind == ModelTreeKind::Leaves;
    let position = |index: u32| mesh.vertices[index as usize].position;
    let phase = |triangle: &[u32; 3]| tree[triangle[0] as usize].phase;
    // Triangles of one leaf card or branch follow each other and share their phase.
    let pieces: Vec<_> = mesh
        .indices
        .as_chunks::<3>()
        .0
        .chunk_by(|a, b| phase(a) == phase(b))
        .collect();
    let kept: Vec<_> = if leaves {
        // The generator makes every fourth card an inner one, so a fixed step could keep only those.
        let pick = |group: &[&[[u32; 3]]]| (phase(&group[0][0]) * group.len() as f32) as usize;
        pieces
            .chunks(SHADOW_LEAVES)
            .map(|group| group[pick(group).min(group.len() - 1)])
            .collect()
    } else {
        let area = |piece: &[[u32; 3]]| {
            let area = |triangle: &[u32; 3]| {
                let [a, b, c] = triangle.map(position);
                let (u, v) = (sum(b, a, -1.0), sum(c, a, -1.0));
                (dot(u, u) * dot(v, v) - dot(u, v).powi(2)).max(0.0).sqrt()
            };
            piece.iter().map(area).sum::<f32>()
        };
        let areas: Vec<_> = pieces.iter().map(|piece| area(piece)).collect();
        let least = areas.iter().sum::<f32>() * SHADOW_BRANCH;
        let kept = pieces
            .iter()
            .zip(&areas)
            .filter(|(_, area)| **area >= least);
        kept.map(|(piece, _)| *piece).collect()
    };
    let mut out = ModelMesh {
        vertices: Vec::new(),
        indices: Vec::new(),
        tree: None,
        ..mesh.clone()
    };
    let mut wind = Vec::new();
    for piece in kept {
        let ids = piece.as_flattened();
        let (first, last) = (*ids.iter().min().unwrap(), *ids.iter().max().unwrap());
        let base = out.vertices.len();
        let range = first as usize..last as usize + 1;
        out.vertices.extend(&mesh.vertices[range.clone()]);
        wind.extend(&tree[range]);
        if leaves {
            shape_leaf(&mut out.vertices[base..]);
        }
        let ids = ids.iter().map(|index| index - first + base as u32);
        out.indices.extend(ids);
    }
    if let Some(surface) = &mut out.material.tree {
        surface.fall = None;
    }
    out.tree = Some(wind);
    Some(out)
}

/// Makes a card stand for the leaves left out around it: larger, with narrow ends, and deeper in
/// the crown, so that the leaves in front of it stay lit.
fn shape_leaf(card: &mut [ModelVertex]) {
    let count = card.len() as f32;
    let mean = |value: fn(&ModelVertex) -> [f32; 3]| {
        let add = |total, vertex| sum(total, value(vertex), 1.0 / count);
        card.iter().fold([0.0; 3], add)
    };
    let (center, normal) = (mean(|vertex| vertex.position), mean(|vertex| vertex.normal));
    let radius = card
        .iter()
        .map(|vertex| sum(vertex.position, center, -1.0))
        .map(|offset| dot(offset, offset).sqrt())
        .fold(0.0, f32::max);
    let scale = (SHADOW_LEAVES as f32).sqrt() * SHADOW_LEAF_FILL;
    // A bent card has three rows of two vertices, a flat one has two.
    let rows = card.len() / 2;
    for (row, pair) in card.as_chunks_mut::<2>().0.iter_mut().enumerate() {
        let ends = pair.each_ref().map(|vertex| vertex.position);
        // A quarter of the way to the other end halves the width.
        let narrow = if rows > 2 && (row == 0 || row + 1 == rows) {
            0.25
        } else {
            0.0
        };
        for (vertex, other) in pair.iter_mut().zip([ends[1], ends[0]]) {
            let end = sum(vertex.position, sum(other, vertex.position, -1.0), narrow);
            let position = sum(center, sum(end, center, -1.0), scale);
            vertex.position = sum(position, normal, -radius * scale * SHADOW_LEAF_SINK);
        }
    }
}

/// Bend at full height of a stem that follows the vertices of a tree: a least squares line
/// through the pivot, since planes can only interpolate linearly.
fn tree_bend(model: &Model, min: f32, max: f32) -> f32 {
    let (mut product, mut square) = (0.0f64, 0.0f64);
    for mesh in &model.meshes {
        for (vertex, tree) in mesh.vertices.iter().zip(mesh.tree.iter().flatten()) {
            let height = f64::from((vertex.position[1] - min) / (max - min).max(1e-6));
            product += height * f64::from(tree.bend);
            square += height * height;
        }
    }
    (product / square.max(1e-9)) as f32
}

fn planes(
    model: &Model,
    [min, max]: [[f32; 3]; 2],
    views: &[View; 2],
    rects: [[f32; 4]; 2],
    [metallic, roughness]: [f32; 2],
) -> ModelMesh {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for (index, (view, rect)) in views.iter().zip(rects).enumerate() {
        // Through the pivot, where the stem stands, unless the model lies beside it.
        let depth = 0f32.clamp(
            dot(min, view.towards).min(dot(max, view.towards)),
            dot(min, view.towards).max(dot(max, view.towards)),
        );
        let first = vertices.len() as u32;
        for [u, v] in [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]] {
            let right = rect[0] + (rect[2] - rect[0]) * u;
            vertices.push(ModelVertex {
                position: [
                    view.right[0] * right + view.towards[0] * depth,
                    rect[3] + (rect[1] - rect[3]) * v,
                    view.right[2] * right + view.towards[2] * depth,
                ],
                normal: view.towards,
                uv: [(index as f32 + u) * 0.5, v],
                tangent: [view.right[0], view.right[1], view.right[2], 1.0],
            });
        }
        indices.extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }
    let surfaces = || model.meshes.iter().filter_map(|mesh| mesh.material.tree);
    let tree = surfaces().next().map(|first| ModelTreeSurface {
        fall: None,
        pixelated: false,
        ..surfaces()
            .find(|surface| surface.kind == ModelTreeKind::Leaves)
            .unwrap_or(first)
    });
    let bend = tree_bend(model, min[1], max[1]);
    ModelMesh {
        tree: tree.map(|_| {
            vertices
                .iter()
                .map(|vertex| ModelTreeVertex {
                    color: [1.0; 3],
                    bend: bend
                        * ((vertex.position[1] - min[1]) / (max[1] - min[1]).max(1e-6)).max(0.0),
                    flutter: 0.0,
                    phase: 0.0,
                })
                .collect()
        }),
        vertices,
        indices,
        material: ModelMaterial {
            metallic,
            roughness,
            alpha_mode: ModelAlphaMode::Mask {
                cutoff: ALPHA_CUTOFF,
            },
            double_sided: true,
            tree,
            ..ModelMaterial::default()
        },
        skin: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::MaterialAsset;

    /// A rectangle spanned by `right` and `up` from its lower left corner, facing `normal`.
    fn quad(corner: [f32; 3], right: [f32; 3], up: [f32; 3], color: [f32; 3]) -> ModelMesh {
        let normal = [
            right[1] * up[2] - right[2] * up[1],
            right[2] * up[0] - right[0] * up[2],
            right[0] * up[1] - right[1] * up[0],
        ];
        ModelMesh {
            vertices: [[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]]
                .map(|uv| ModelVertex {
                    position: std::array::from_fn(|axis| {
                        corner[axis] + right[axis] * uv[0] + up[axis] * (1.0 - uv[1])
                    }),
                    normal,
                    uv,
                    tangent: [0.0; 4],
                })
                .into(),
            indices: vec![0, 1, 2, 0, 2, 3],
            material: ModelMaterial {
                base_color: color,
                ..ModelMaterial::default()
            },
            skin: None,
            tree: None,
        }
    }

    fn model(meshes: Vec<ModelMesh>, textures: Vec<TextureData>) -> Model {
        Model {
            lods: Vec::new(),
            meshes,
            textures,
            skeleton: None,
            animations: vec![],
        }
    }

    fn foliage(model: Model) -> (TerrainFoliageType, FoliageAssets) {
        let mut ty = TerrainFoliageType::new(0, "Tree");
        ty.model = Some("/tree.fbx".into());
        let mut assets = FoliageAssets::default();
        assets.models.insert("tree.fbx".into(), model);
        (ty, assets)
    }

    fn bake(model: Model) -> Option<Billboard> {
        let (ty, assets) = foliage(model);
        bake_billboard(&ty, &assets)
    }

    fn texel(billboard: &Billboard, view: usize, u: f32, v: f32) -> [u8; 4] {
        let x = view * VIEW[0] + (u * VIEW[0] as f32) as usize;
        let index = ((v * VIEW[1] as f32) as usize * VIEW[0] * 2 + x) * 4;
        billboard.albedo[index..index + 4].try_into().unwrap()
    }

    const RED: [f32; 3] = [1.0, 0.0, 0.0];
    const GREEN: [f32; 3] = [0.0, 1.0, 0.0];
    const BLUE: [f32; 3] = [0.0, 0.0, 1.0];

    /// Faces +Z on the right half with a blue top, and +X on the half with negative Z.
    fn sign() -> Model {
        model(
            vec![
                quad([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], RED),
                quad([0.0, 1.0, 1.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], BLUE),
                quad([1.0, 0.0, 0.0], [0.0, 0.0, -1.0], [0.0, 2.0, 0.0], GREEN),
                quad([-1.0, 0.0, 0.0], [0.01, 0.0, 0.0], [0.0, 0.01, 0.0], RED),
            ],
            vec![],
        )
    }

    #[test]
    fn views_are_upright_and_face_front_and_side() {
        let billboard = bake(sign()).unwrap();
        assert_eq!(texel(&billboard, 0, 0.75, 0.75), [255, 0, 0, 255]);
        assert_eq!(texel(&billboard, 0, 0.75, 0.25), [0, 0, 255, 255]);
        assert_eq!(texel(&billboard, 0, 0.25, 0.25)[3], 0);
        // The side is seen from +X: negative Z lies on the right.
        assert_eq!(texel(&billboard, 1, 0.75, 0.5), [0, 255, 0, 255]);
        assert_eq!(texel(&billboard, 1, 0.25, 0.5)[3], 0);
        // Every plane contains the axis of the stem and covers the bounds with one margin.
        let mesh = &billboard.mesh;
        assert_eq!((mesh.vertices.len(), mesh.indices.len()), (8, 12));
        for (plane, axis) in [(&mesh.vertices[..4], 2), (&mesh.vertices[4..], 0)] {
            assert!(plane.iter().all(|vertex| vertex.position[axis] == 0.0));
            let side = 2 - axis;
            for (axis, low, high) in [(1, 0.0, 2.0), (side, -1.0, 1.0)] {
                let values = plane.iter().map(|vertex| vertex.position[axis]);
                let min = values.clone().fold(f32::INFINITY, f32::min);
                let max = values.fold(f32::NEG_INFINITY, f32::max);
                assert!(min < low && min > low - 0.05, "{min}");
                assert!(max > high && max < high + 0.05, "{max}");
            }
        }
        assert!(mesh.tree.is_none() && mesh.material.double_sided);
        // Normals are relative to the view, so both faces look at their viewer.
        let normals = billboard.normals.data();
        let center = (VIEW[1] / 2 * VIEW[0] * 2 + VIEW[0] * 3 / 4) * 4;
        assert_eq!(normals[center..center + 3], [128, 128, 255]);
    }

    #[test]
    fn bakes_are_deterministic_and_sized_for_all_mips() {
        let (a, b) = (bake(sign()).unwrap(), bake(sign()).unwrap());
        assert_eq!(a.albedo, b.albedo);
        assert_eq!(a.normals.data(), b.normals.data());
        assert_eq!(a.mesh, b.mesh);
        let texels: usize = (0..10).map(|level| (512usize >> level).pow(2)).sum();
        assert_eq!(a.albedo.len(), texels * 4);
        assert_eq!(a.normals.data().len(), texels * 4);
    }

    #[test]
    fn mask_keeps_its_coverage_in_every_mip() {
        // Leaves: scattered single texels of 64x64, a third of the area.
        let rgba = (0..64 * 64u32)
            .flat_map(|index| {
                let hash = (index ^ (index >> 5)).wrapping_mul(0x9e37_79b9) >> 16;
                [40, 160, 30, if hash.is_multiple_of(3) { 255 } else { 0 }]
            })
            .collect();
        let mut leaves = quad([-1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [1.0; 3]);
        leaves.material.base_color_texture = Some(0);
        leaves.material.alpha_mode = ModelAlphaMode::Mask { cutoff: 0.5 };
        let texture = TextureData {
            width: 64,
            height: 64,
            rgba,
        };
        let billboard = bake(model(vec![leaves], vec![texture])).unwrap();
        let mut offset = 0;
        let mut coverages = Vec::new();
        for level in 0..7 {
            let size = 512usize >> level;
            let texels = &billboard.albedo[offset..offset + size * size * 4];
            offset += texels.len();
            let front = texels
                .as_chunks::<4>()
                .0
                .chunks(size)
                .flat_map(|row| &row[..size / 2]);
            let covered: Vec<_> = front.filter(|texel| texel[3] >= 128).collect();
            coverages.push(covered.len() as f32 / (size * size / 2) as f32);
            // No black from the empty texels.
            assert!(covered.iter().all(|texel| texel[1] > 150), "level {level}");
        }
        assert!((0.25..0.4).contains(&coverages[0]), "{coverages:?}");
        for coverage in &coverages {
            assert!((coverage - coverages[0]).abs() < 0.04, "{coverages:?}");
        }
    }

    #[test]
    fn trees_bake_their_tint_and_bend_as_a_whole() {
        let mut leaves = quad([-1.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 4.0, 0.0], [1.0; 3]);
        leaves.material.tree = Some(ModelTreeSurface {
            fall: None,
            kind: ModelTreeKind::Leaves,
            pixelated: true,
            translucency: 0.5,
        });
        leaves.tree = Some(
            leaves
                .vertices
                .iter()
                .map(|vertex| ModelTreeVertex {
                    color: [0.0, 0.5, 1.0],
                    bend: vertex.position[1] * 0.25,
                    flutter: 1.0,
                    phase: 0.5,
                })
                .collect(),
        );
        let billboard = bake(model(vec![leaves], vec![])).unwrap();
        assert_eq!(texel(&billboard, 0, 0.5, 0.5), [0, 188, 255, 255]);
        let surface = billboard.mesh.material.tree.unwrap();
        assert!(surface.kind == ModelTreeKind::Leaves && !surface.pixelated);
        for (vertex, tree) in billboard
            .mesh
            .vertices
            .iter()
            .zip(billboard.mesh.tree.unwrap())
        {
            // The pivot stays, the top follows the vertices of the tree.
            let expected = vertex.position[1].max(0.0) * 0.25;
            assert!((tree.bend - expected).abs() < 1e-3);
            assert_eq!((tree.flutter, tree.color), (0.0, [1.0; 3]));
        }
    }

    #[test]
    fn overridden_materials_replace_those_of_the_model() {
        let (mut ty, mut assets) = foliage(model(
            vec![quad(
                [-1.0, 0.0, 0.0],
                [2.0, 0.0, 0.0],
                [0.0, 2.0, 0.0],
                RED,
            )],
            vec![],
        ));
        ty.materials = vec!["/bark.rvemat".into()];
        let material = MaterialAsset::parse(
            "bark.rvemat",
            "[properties]\nbase_color = [0.0, 1.0, 0.0]\nroughness = 0.25\n",
        )
        .unwrap();
        assets
            .material_assets
            .insert("bark.rvemat".into(), Ok(material));
        let billboard = bake_billboard(&ty, &assets).unwrap();
        assert_eq!(texel(&billboard, 0, 0.5, 0.5), [0, 255, 0, 255]);
        assert_eq!(billboard.mesh.material.roughness, 0.25);
    }

    #[test]
    fn gaps_between_leaves_are_darker_than_the_leaves() {
        let bars = (0..8).map(|index| {
            quad(
                [index as f32 * 0.25 - 1.0, 0.0, 0.5],
                [0.125, 0.0, 0.0],
                [0.0, 2.0, 0.0],
                [0.5; 3],
            )
        });
        let back = quad(
            [-1.0, 0.0, -0.5],
            [2.0, 0.0, 0.0],
            [0.0, 2.0, 0.0],
            [0.5; 3],
        );
        let billboard = bake(model(bars.chain([back]).collect(), vec![])).unwrap();
        let row = |u: f32| texel(&billboard, 0, u, 0.5)[0];
        let (leaf, gap) = (row(0.53), row(0.59));
        assert_eq!(leaf, 188);
        assert!(gap < 170, "{gap}");
    }

    #[test]
    fn models_without_visible_surface_have_no_billboard() {
        assert!(bake(model(vec![], vec![])).is_none());
        let point = quad([0.0; 3], [0.0; 3], [0.0; 3], RED);
        assert!(bake(model(vec![point], vec![])).is_none());
        let mut clear = quad([0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], RED);
        clear.material.opacity = 0.2;
        clear.material.alpha_mode = ModelAlphaMode::Mask { cutoff: 0.5 };
        assert!(bake(model(vec![clear], vec![])).is_none());
        let mut ty = TerrainFoliageType::new(0, "Missing");
        assert!(bake_billboard(&ty, &FoliageAssets::default()).is_none());
        ty.model = Some("/missing.fbx".into());
        assert!(bake_billboard(&ty, &FoliageAssets::default()).is_none());
    }

    #[test]
    fn trees_get_small_shadow_casters_with_their_own_wind() {
        let phase = |index: usize| index as f32 / 16.0;
        let tree = |mesh: &mut ModelMesh, kind| {
            mesh.material.tree = Some(ModelTreeSurface {
                fall: None,
                kind,
                pixelated: false,
                translucency: 0.0,
            });
        };
        let part = |cards: Vec<ModelMesh>, kind| {
            let mut part = quad([0.0; 3], [0.0; 3], [0.0; 3], RED);
            (part.vertices, part.indices) = (vec![], vec![]);
            let mut wind = vec![];
            for (index, card) in cards.into_iter().enumerate() {
                let base = part.vertices.len() as u32;
                part.indices.extend(card.indices.iter().map(|i| i + base));
                part.vertices.extend(card.vertices);
                wind.extend(
                    [ModelTreeVertex {
                        color: RED,
                        bend: index as f32,
                        flutter: 0.0,
                        phase: phase(index),
                    }; 4],
                );
            }
            part.tree = Some(wind);
            tree(&mut part, kind);
            part
        };
        let card = |x: usize, size: f32| {
            quad(
                [x as f32 * 10.0, 0.0, 0.0],
                [size, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                RED,
            )
        };
        let leaves = part(
            (0..16).map(|x| card(x, 1.0)).collect(),
            ModelTreeKind::Leaves,
        );
        let bark = part(
            vec![card(0, 5.0), card(1, 0.01), card(2, 1.0)],
            ModelTreeKind::Bark,
        );
        let model = model(vec![bark, leaves], vec![]);
        let [bark, leaves]: [ModelMesh; 2] = shadow_casters(&model).unwrap().try_into().unwrap();
        assert_eq!(
            shadow_casters(&model).unwrap(),
            [bark.clone(), leaves.clone()]
        );
        // The twig is gone, everything else of the bark is unchanged.
        let source = &model.meshes[0];
        assert_eq!(
            bark.vertices,
            [&source.vertices[..4], &source.vertices[8..]].concat()
        );
        assert_eq!(bark.indices, [0, 1, 2, 0, 2, 3, 4, 5, 6, 4, 6, 7]);
        // One card for every six, larger and deeper in the crown, with the bend of its source.
        assert_eq!(leaves.indices.len(), 3 * 6);
        let wind = leaves.tree.as_ref().unwrap();
        for (card, wind) in leaves.vertices.chunks(4).zip(wind.chunks(4)) {
            let source = &model.meshes[1].vertices[wind[0].bend as usize * 4..][..4];
            assert!(
                wind.iter()
                    .all(|vertex| vertex.phase == phase(wind[0].bend as usize))
            );
            let width = card[1].position[0] - card[0].position[0];
            assert!((width - 6f32.sqrt() * SHADOW_LEAF_FILL).abs() < 1e-4);
            let center = |card: &[ModelVertex]| (card[0].position[0] + card[1].position[0]) / 2.0;
            assert!((center(card) - center(source)).abs() < 1e-4);
            assert!(
                card.iter()
                    .all(|v| v.position[2] < source[0].position[2] - 0.5)
            );
        }
        // Other models keep casting their own shadow.
        assert_eq!(shadow_casters(&sign()), None);
        assert!(bake(sign()).unwrap().shadows.is_empty());
    }
}
