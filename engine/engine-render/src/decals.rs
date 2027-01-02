//! Ordered box projectors for forward opaque shading.
use crate::*;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Decal {
    /// Column-major transform in frame coordinates without the projector size.
    pub model: [[f32; 4]; 4],
    /// Exact world placement; captures and the stale check do not depend on the view origin.
    pub position: WorldPoint,
    /// Full box dimensions. Projection follows local -Z.
    pub size: [f32; 3],
    pub base_color: [f32; 3],
    pub texture: Option<TextureId>,
    pub texture_scale: f32,
    pub layer_mask: u32,
    pub is_static: bool,
}

const LIMIT: usize = 16;
const TEXTURES: usize = 4;
const FLOATS: usize = 4 + LIMIT * 20;
type Matrix = [[f32; 4]; 4];

/// Per-joint bounds in homogeneous coordinates. A vertex with weights summing to s
/// lies in the convex hull of its influencing joints applied to s * (position, 1).
/// skin.comp keeps unweighted vertices in place and does not normalize the weights.
#[derive(Default)]
pub(crate) struct SkinBounds {
    joints: std::collections::BTreeMap<Option<u32>, JointBounds>,
}

struct JointBounds {
    min: [f32; 4],
    max: [f32; 4],
}

impl SkinBounds {
    pub(crate) fn new(vertices: &[Vertex], influences: &[SkinVertex]) -> Self {
        let mut bounds = Self::default();
        for (v, skin) in vertices.iter().zip(influences) {
            let sum = skin.weights.iter().sum::<f32>();
            let [x, y, z] = v.position;
            let point = [x, y, z, 1.].map(|c| if sum > 0. { c * sum } else { c });
            if !point.iter().all(|c| c.is_finite()) {
                return Self::default();
            }
            let mut include = |joint| {
                let b = bounds.joints.entry(joint).or_insert(JointBounds {
                    min: point,
                    max: point,
                });
                for (i, c) in point.into_iter().enumerate() {
                    b.min[i] = b.min[i].min(c);
                    b.max[i] = b.max[i].max(c);
                }
            };
            if sum == 0. {
                include(None);
            } else {
                for (index, weight) in skin.joints.iter().zip(skin.weights) {
                    if weight > 0. {
                        include(Some(*index));
                    }
                }
            }
        }
        bounds
    }

    fn posed(&self, palette: &[Matrix]) -> Option<LocalBounds> {
        if self.joints.is_empty() {
            return None;
        }
        let mut bounds = LocalBounds {
            min: [f32::INFINITY; 3],
            max: [f32::NEG_INFINITY; 3],
        };
        for (&joint, b) in &self.joints {
            let m = match joint {
                Some(i) => palette.get(i as usize)?,
                None => &IDENTITY_MATRIX,
            };
            for axis in 0..3 {
                let (mut lo, mut hi) = (0., 0.);
                for (i, col) in m.iter().enumerate() {
                    let a = col[axis] * b.min[i];
                    let z = col[axis] * b.max[i];
                    lo += a.min(z);
                    hi += a.max(z);
                }
                if !lo.is_finite() || !hi.is_finite() {
                    return None;
                }
                bounds.min[axis] = bounds.min[axis].min(lo);
                bounds.max[axis] = bounds.max[axis].max(hi);
            }
        }
        Some(bounds)
    }
}

struct Projector {
    decal: Decal,
    inverse: Matrix,
}

impl Projector {
    fn new(decal: Decal, frustum: Frustum) -> Option<Self> {
        if decal.layer_mask == 0
            || !decal.size.iter().all(|s| s.is_finite() && *s > 0.)
            || !decal.base_color.iter().all(|x| x.is_finite())
            || !decal.texture_scale.is_finite()
        {
            return None;
        }
        let mut model = decal.model;
        for (column, size) in model.iter_mut().zip(decal.size) {
            for value in column {
                *value *= size;
            }
        }
        let bounds = LocalBounds {
            min: [-0.5; 3],
            max: [0.5; 3],
        };
        if !frustum.intersects(model, bounds) {
            return None;
        }
        Some(Self {
            decal,
            inverse: environment::inverse4x4(model)?,
        })
    }

    fn affects(&self, layer: u8, receiver: Option<(Matrix, LocalBounds)>) -> bool {
        if layer >= 32 || self.decal.layer_mask & (1 << layer) == 0 {
            return false;
        }
        let Some((model, bounds)) = receiver else {
            return true;
        };
        // Conservative interval test in projector space, including shear from parents.
        let m = multiply_4x4(self.inverse, model);
        (0..3).all(|axis| {
            let mut lo = m[3][axis];
            let mut hi = lo;
            for (i, column) in m[..3].iter().enumerate() {
                let a = column[axis] * bounds.min[i];
                let b = column[axis] * bounds.max[i];
                lo += a.min(b);
                hi += a.max(b);
            }
            lo <= 0.50001 && hi >= -0.50001
        })
    }
}

struct List {
    data: [f32; FLOATS],
    textures: [TextureId; TEXTURES],
}

impl List {
    fn pack(projectors: &[Projector], indices: &[usize]) -> Result<Self, &'static str> {
        if indices.len() > LIMIT {
            return Err("more than 16 projectors");
        }
        let mut list = Self {
            data: [0.; FLOATS],
            textures: [TextureId(WHITE_SRGB_TEXTURE); TEXTURES],
        };
        list.data[0] = indices.len() as f32;
        let mut used = 0;
        for (&index, out) in indices.iter().zip(list.data[4..].as_chunks_mut::<20>().0) {
            let p = &projectors[index];
            for (axis, row) in out[..12].as_chunks_mut::<4>().0.iter_mut().enumerate() {
                row.copy_from_slice(&p.inverse.map(|c| c[axis]));
            }
            out[12..15].copy_from_slice(&p.decal.base_color);
            out[15] = p.decal.texture_scale;
            out[16] = if let Some(texture) = p.decal.texture {
                let slot = list.textures[..used]
                    .iter()
                    .position(|&t| t == texture)
                    .unwrap_or(used);
                if slot == TEXTURES {
                    return Err("more than 4 distinct projector textures");
                }
                list.textures[slot] = texture;
                used = used.max(slot + 1);
                slot as f32
            } else {
                -1.
            };
        }
        Ok(list)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    Mesh,
    Tree,
    Surface(ShaderId),
    Terrain,
}

#[derive(Default)]
pub(crate) struct Plan {
    projectors: Vec<Projector>,
    indices: HashMap<Vec<usize>, Option<usize>>,
    lists: Vec<List>,
    meshes: Vec<Option<(Kind, usize)>>,
}

impl Plan {
    pub(crate) fn new(renderer: &Renderer, source: &TerrainFrameSource<'_, '_>) -> Self {
        let frame = source.frame;
        if frame.decals.is_empty() {
            return Self::default();
        }
        let frustum = Frustum::from_view_projection_with_padding(
            multiply_4x4(frame.camera.projection, frame.camera.view),
            source.culling_padding,
        );
        let mut plan = Self {
            projectors: frame
                .decals
                .iter()
                .filter_map(|&d| Projector::new(d, frustum))
                .collect(),
            ..Default::default()
        };
        if !plan.active() {
            return plan;
        }
        plan.meshes = frame
            .draws
            .iter()
            .map(|draw| {
                let material = material_for_draw(&renderer.materials, draw)?;
                if !matches!(material.alpha_mode, AlphaMode::Opaque) {
                    return None;
                }
                let mesh = renderer.meshes.get(draw.mesh.0)?.as_ref()?;
                let tree = tree_stream(material, mesh).is_some();
                let bounds = if tree {
                    None
                } else if let Some(skin) = draw.skin {
                    mesh.skin.as_ref().and_then(|mesh| {
                        mesh.decal_bounds
                            .posed(frame.joint_palettes.get(skin.palette as usize)?)
                    })
                } else {
                    mesh.bounds
                };
                if bounds.is_some_and(|b| !frustum.intersects(draw.model, b)) {
                    return None;
                }
                let kind = if tree {
                    Kind::Tree
                } else {
                    material.shader.map_or(Kind::Mesh, Kind::Surface)
                };
                let list = plan.list(draw.layer, bounds.map(|b| (draw.model, b)))?;
                Some((kind, list))
            })
            .collect();
        plan
    }

    pub(crate) fn active(&self) -> bool {
        !self.projectors.is_empty()
    }

    pub(crate) fn list(
        &mut self,
        layer: u8,
        receiver: Option<(Matrix, LocalBounds)>,
    ) -> Option<usize> {
        let indices: Vec<_> = self
            .projectors
            .iter()
            .enumerate()
            .filter_map(|(i, p)| p.affects(layer, receiver).then_some(i))
            .collect();
        if indices.is_empty() {
            return None;
        }
        *self.indices.entry(indices).or_insert_with_key(|key| {
            match List::pack(&self.projectors, key) {
                Ok(list) => {
                    self.lists.push(list);
                    Some(self.lists.len() - 1)
                }
                Err(reason) => {
                    log::warn!(
                        "Skipping decals on receiver layer {layer}: {reason} ({} projectors)",
                        key.len()
                    );
                    None
                }
            }
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Binding {
    pub(crate) set: vk::DescriptorSet,
    pub(crate) layout: vk::PipelineLayout,
    pipelines: [[vk::Pipeline; 2]; 2],
}

impl Binding {
    pub(crate) fn pipeline(self, mrt: bool, equal: bool) -> vk::Pipeline {
        self.pipelines[mrt as usize][equal as usize]
    }
}

#[derive(Default)]
pub(crate) struct View {
    pub(crate) meshes: Vec<Option<Binding>>,
    pub(crate) terrain: Vec<Binding>,
}

pub(crate) struct Resources {
    _pool: OwnedDescriptorPool,
    _buffer: HostBuffer,
    _textures: Vec<Arc<Texture>>,
}

#[derive(Default)]
pub(crate) struct State {
    set: Option<vk::DescriptorSetLayout>,
    layouts: [Option<vk::PipelineLayout>; 2],
    pub(crate) pipelines: HashMap<(Kind, bool), [vk::Pipeline; 2]>,
    pub(crate) slots: [Vec<Resources>; FRAMES_IN_FLIGHT],
    unavailable: [bool; 2],
}

impl State {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        self.slots = Default::default();
        // SAFETY: renderer teardown waits for the device before releasing dependent objects.
        unsafe {
            for p in self.pipelines.drain().flat_map(|(_, p)| p) {
                device.destroy_pipeline(p, None);
            }
            for layout in self.layouts.into_iter().flatten() {
                device.destroy_pipeline_layout(layout, None);
            }
            if let Some(set) = self.set.take() {
                device.destroy_descriptor_set_layout(set, None);
            }
        }
    }
}

// Sets 0 and 2 have eight images, two UBOs, three samplers and four storage buffers.
// Set 3 adds four images and one UBO. The terrain set is always classic.
fn supported(
    l: &vk::PhysicalDeviceLimits,
    idx: &vk::PhysicalDeviceDescriptorIndexingProperties<'_>,
    terrain: bool,
    bindless: bool,
) -> bool {
    let (images, uniforms, samplers, storage) = if terrain {
        (23, 4, 5, 6)
    } else if bindless {
        (12, 3, 3, 4)
    } else {
        (27, 5, 4, 4)
    };
    l.max_bound_descriptor_sets >= 4
        && l.max_uniform_buffer_range >= (FLOATS * 4) as u32
        && l.max_per_stage_descriptor_sampled_images
            .min(l.max_descriptor_set_sampled_images)
            >= images
        && l.max_per_stage_descriptor_uniform_buffers
            .min(l.max_descriptor_set_uniform_buffers)
            >= uniforms
        && l.max_per_stage_descriptor_samplers
            .min(l.max_descriptor_set_samplers)
            >= samplers
        && l.max_per_stage_resources >= images + uniforms + samplers + storage
        && (terrain
            || !bindless
            || (idx
                .max_per_stage_descriptor_update_after_bind_uniform_buffers
                .min(idx.max_descriptor_set_update_after_bind_uniform_buffers)
                >= uniforms
                && idx
                    .max_per_stage_descriptor_update_after_bind_sampled_images
                    .min(idx.max_descriptor_set_update_after_bind_sampled_images)
                    >= bindless_shader::BINDLESS_TEXTURE_CAPACITY + images
                && idx.max_per_stage_update_after_bind_resources
                    >= bindless_shader::BINDLESS_TEXTURE_CAPACITY
                        + images
                        + uniforms
                        + samplers
                        + storage
                        + 2))
}

impl Renderer {
    fn decal_layout(&mut self, terrain: bool) -> Result<Option<vk::PipelineLayout>, RenderError> {
        let index = terrain as usize;
        if self.decals.layouts[index].is_some() || self.decals.unavailable[index] {
            return Ok(self.decals.layouts[index]);
        }
        let mut idx = vk::PhysicalDeviceDescriptorIndexingProperties::default();
        let mut props = vk::PhysicalDeviceProperties2::default().push_next(&mut idx);
        // SAFETY: the descriptor indexing properties are part of the supported Vulkan version.
        unsafe {
            self.instance()?
                .get_physical_device_properties2(self.physical_device, &mut props)
        };
        let limits = props.properties.limits;
        if !supported(&limits, &idx, terrain, self.bindless.is_some()) {
            self.decals.unavailable[index] = true;
            log::warn!(
                "Decals disabled: descriptor limits (terrain={terrain}, bindless={}, sampled images/stage={}, uniform buffers/stage={}, resources/stage={})",
                self.bindless.is_some(),
                limits.max_per_stage_descriptor_sampled_images,
                limits.max_per_stage_descriptor_uniform_buffers,
                limits.max_per_stage_resources
            );
            return Ok(None);
        }
        let device = self.device()?.clone();
        let set = if let Some(layout) = self.decals.set {
            layout
        } else {
            let bindings = [0, 1, 2, 3, 4].map(|i| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(i)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT)
                    .descriptor_type(if i == 0 {
                        vk::DescriptorType::UNIFORM_BUFFER
                    } else {
                        vk::DescriptorType::SAMPLED_IMAGE
                    })
            });
            let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
            // SAFETY: the bindings match RveDecalList and its four separate images.
            let layout = unsafe { device.create_descriptor_set_layout(&info, None) }?;
            self.decals.set = Some(layout);
            layout
        };
        let material = if terrain {
            self.terrains
                .set_layout
                .ok_or(RenderError::InvalidState("missing terrain layout"))?
        } else {
            self.material_set_layout()?
        };
        let sets = [
            self.frame_set_layout()?,
            material,
            self.environment_set_layout
                .ok_or(RenderError::InvalidState("missing environment layout"))?,
            set,
        ];
        let ranges = [pipelines::scene_push_range(terrain)];
        let info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&sets)
            .push_constant_ranges(&ranges);
        // SAFETY: sets 0..2 and the push range are identical to the base pipeline.
        let layout = unsafe { device.create_pipeline_layout(&info, None) }?;
        self.decals.layouts[index] = Some(layout);
        Ok(Some(layout))
    }

    fn upload_decals(
        &mut self,
        lists: &[List],
        slot: usize,
    ) -> Result<Vec<vk::DescriptorSet>, RenderError> {
        let device = self.device()?;
        let instance = self.instance()?;
        // SAFETY: physical device belongs to this instance.
        let alignment = unsafe { instance.get_physical_device_properties(self.physical_device) }
            .limits
            .min_uniform_buffer_offset_alignment as usize;
        let stride = (FLOATS * 4).next_multiple_of(alignment);
        let mut bytes = vec![0u8; stride * lists.len()];
        for (dst, list) in bytes.chunks_exact_mut(stride).zip(lists) {
            dst[..FLOATS * 4].copy_from_slice(&float_bytes::<{ FLOATS * 4 }>(&list.data));
        }
        let buffer = HostBuffer::new(
            instance,
            device,
            self.physical_device,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            &bytes,
        )?;
        let count = lists.len() as u32;
        let sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(count),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(count * TEXTURES as u32),
        ];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(count)
                .pool_sizes(&sizes),
        )?;
        let layouts = vec![self.decals.set.unwrap(); lists.len()];
        let alloc = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool.handle)
            .set_layouts(&layouts);
        // SAFETY: one descriptor set per distinct list in this view.
        let sets = unsafe { device.allocate_descriptor_sets(&alloc) }?;
        let mut textures = Vec::new();
        for (i, (&set, list)) in sets.iter().zip(lists).enumerate() {
            let uniform = [vk::DescriptorBufferInfo::default()
                .buffer(buffer.buffer)
                .offset((stride * i) as u64)
                .range((FLOATS * 4) as u64)];
            let mut images = [vk::DescriptorImageInfo::default(); TEXTURES];
            for (image, id) in images.iter_mut().zip(list.textures) {
                let texture = self
                    .textures
                    .get(id.0)
                    .and_then(Option::as_ref)
                    .ok_or_else(|| {
                        RenderError::InvalidTexture(format!("invalid decal texture {}", id.0))
                    })?;
                *image = image
                    .image_view(texture.image.view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL);
                textures.push(Arc::clone(texture));
            }
            let mut writes = [vk::WriteDescriptorSet::default().dst_set(set); 5];
            writes[0] = writes[0]
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&uniform);
            for (i, image) in images.iter().enumerate() {
                writes[i + 1] = writes[i + 1]
                    .dst_binding(i as u32 + 1)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(std::slice::from_ref(image));
            }
            // SAFETY: freshly allocated set, all resources retained until slot completion.
            unsafe { device.update_descriptor_sets(&writes, &[]) };
        }
        self.decals.slots[slot].push(Resources {
            _pool: pool,
            _buffer: buffer,
            _textures: textures,
        });
        Ok(sets)
    }

    pub(crate) fn prepare_decals(
        &mut self,
        plan: Plan,
        terrain: bool,
        slot: usize,
        frame: &Frame<'_>,
    ) -> Result<View, RenderError> {
        if plan.lists.is_empty() {
            return Ok(View::default());
        }
        let mrt = self.ssr.variants_ready && frame.view.post.ssr_requested(frame.debug_view);
        let mut bindings = HashMap::new();
        for kind in plan
            .meshes
            .iter()
            .flatten()
            .map(|&(kind, _)| kind)
            .chain(terrain.then_some(Kind::Terrain))
        {
            if bindings.contains_key(&kind) {
                continue;
            }
            let Some(layout) = self.decal_layout(kind == Kind::Terrain)? else {
                continue;
            };
            let mut pipelines = [[vk::Pipeline::null(); 2]; 2];
            for (index, pair) in pipelines.iter_mut().enumerate().take(1 + usize::from(mrt)) {
                let key = (kind, index != 0);
                if !self.decals.pipelines.contains_key(&key) {
                    self.build_decal_pipelines(kind, layout, key.1)?;
                }
                *pair = self.decals.pipelines[&key];
            }
            bindings.insert(
                kind,
                Binding {
                    layout,
                    pipelines,
                    set: vk::DescriptorSet::null(),
                },
            );
        }
        if bindings.is_empty() {
            return Ok(View::default());
        }
        let sets = self.upload_decals(&plan.lists, slot)?;
        let meshes = plan
            .meshes
            .into_iter()
            .map(|item| {
                let (kind, i) = item?;
                Some(Binding {
                    set: sets[i],
                    ..*bindings.get(&kind)?
                })
            })
            .collect();
        let terrain = if let Some(binding) = bindings.get(&Kind::Terrain) {
            sets.into_iter()
                .map(|set| Binding { set, ..*binding })
                .collect()
        } else {
            Vec::new()
        };
        Ok(View { meshes, terrain })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decal() -> Decal {
        Decal {
            model: IDENTITY_MATRIX,
            position: WorldPoint::default(),
            size: [1.; 3],
            base_color: [1.; 3],
            texture: None,
            texture_scale: 1.,
            layer_mask: u32::MAX,
            is_static: true,
        }
    }

    fn projector(d: Decal) -> Option<Projector> {
        Projector::new(d, Frustum::from_view_projection(IDENTITY_MATRIX))
    }

    #[test]
    fn inverse_and_packed_rows_preserve_parent_shear_and_projection_axes() {
        let mut d = decal();
        d.model = [
            [0., 2., 0., 0.],
            [-1., 0.5, 0., 0.],
            [0., 0., -1., 0.],
            [0.25, 0., 0.5, 1.],
        ];
        d.size = [2., 4., 0.5];
        d.texture_scale = 2.;
        let p = projector(d).unwrap();
        let list = List::pack(std::slice::from_ref(&p), &[0]).unwrap();
        for (point, expected) in [
            ([0.25, 0., 0.5, 1.], [0., 0., 0.]),
            ([-1.75, 3., 0.25, 1.], [0.5, 0.5, 0.5]),
            ([2.25, -3., 0.75, 1.], [-0.5, -0.5, -0.5]),
        ] {
            let local: [f32; 3] = std::array::from_fn(|axis| {
                let start = 4 + axis * 4;
                list.data[start..start + 4]
                    .iter()
                    .zip(point)
                    .map(|(x, y)| x * y)
                    .sum()
            });
            assert_eq!(local, expected);
        }
        assert_eq!(list.data[19], 2.);
        assert_eq!(list.data[20], -1.);
    }

    #[test]
    fn moving_skin_receives_only_nearby_decals_before_the_texture_limit() {
        let bounds = SkinBounds::new(
            &[Vertex::default()],
            &[SkinVertex {
                joints: [0; 4],
                weights: [1., 0., 0., 0.],
            }],
        );
        let mut plan = Plan::default();
        for i in 0..5 {
            let mut d = decal();
            d.model[3][0] = i as f32 * 0.4 - 0.8;
            d.size = [0.2; 3];
            d.texture = Some(TextureId(i));
            plan.projectors.push(projector(d).unwrap());
        }
        for (x, texture) in [(-0.8, 0), (0.8, 4)] {
            let mut pose = IDENTITY_MATRIX;
            pose[3][0] = x;
            let receiver = bounds.posed(&[pose]).unwrap();
            let list = plan.list(0, Some((IDENTITY_MATRIX, receiver))).unwrap();
            assert_eq!(plan.lists[list].data[0], 1.);
            assert_eq!(plan.lists[list].textures[0], TextureId(texture));
        }
    }

    #[test]
    fn skin_bounds_include_unweighted_vertices_and_non_unit_weights() {
        let vertices = [
            Vertex {
                position: [-3., 0., 0.],
                ..Default::default()
            },
            Vertex::default(),
        ];
        let skin = [
            SkinVertex::default(),
            SkinVertex {
                joints: [0, 1, 0, 0],
                weights: [1., 1., 0., 0.],
            },
        ];
        let bounds = SkinBounds::new(&vertices, &skin);
        let mut pose = IDENTITY_MATRIX;
        pose[3][0] = 2.;
        assert!(bounds.posed(&[pose]).is_none());
        let posed = bounds.posed(&[pose, pose]).unwrap();
        assert_eq!((posed.min[0], posed.max[0]), (-3., 4.));
    }

    #[test]
    fn inclusive_faces_layer_bits_and_missing_pose_bounds() {
        let p = projector(Decal {
            layer_mask: 1 << 31,
            ..decal()
        })
        .unwrap();
        assert!(p.affects(31, None));
        assert!(!p.affects(0, None));
        assert!(!p.affects(32, None));
        for axis in 0..3 {
            for side in [-1., 1.] {
                for (extent, inside) in [(0.5, true), (0.501, false)] {
                    let mut point = [0.; 3];
                    point[axis] = extent * side;
                    assert_eq!(
                        p.affects(
                            31,
                            Some((
                                IDENTITY_MATRIX,
                                LocalBounds {
                                    min: point,
                                    max: point
                                }
                            ))
                        ),
                        inside
                    );
                }
            }
        }
        assert!(
            projector(Decal {
                layer_mask: 0,
                ..decal()
            })
            .is_none()
        );
        assert!(
            projector(Decal {
                model: [[0.; 4]; 4],
                ..decal()
            })
            .is_none()
        );
        assert!(
            projector(Decal {
                size: [1., 0., 1.],
                ..decal()
            })
            .is_none()
        );
        let mut outside = decal();
        outside.model[3][0] = 3.;
        assert!(projector(outside).is_none());
    }

    #[test]
    fn lists_keep_compositing_order_and_reuse_texture_slots() {
        let mut plan = Plan::default();
        for (i, texture) in [1, 2, 1, 3, 4, 5].into_iter().enumerate() {
            plan.projectors.push(
                projector(Decal {
                    texture: Some(TextureId(texture)),
                    base_color: if i == 0 { [1., 0., 0.] } else { [0., 1., 0.] },
                    layer_mask: if i < 2 { 3 } else { 2 },
                    ..decal()
                })
                .unwrap(),
            );
        }
        assert_eq!(plan.list(0, None), Some(0));
        assert_eq!(plan.list(0, None), Some(0));
        assert_eq!(plan.list(1, None), None);
        assert_eq!(plan.lists.len(), 1);
        let blend = |list: &List| {
            let mut rgb = [0.; 3];
            for record in list.data[4..]
                .as_chunks::<20>()
                .0
                .iter()
                .take(list.data[0] as usize)
            {
                for (c, tint) in rgb.iter_mut().zip(&record[12..15]) {
                    *c = (*c + tint) * 0.5;
                }
            }
            rgb
        };
        assert_eq!(blend(&plan.lists[0]), [0.25, 0.5, 0.]);
        assert_eq!(
            blend(&List::pack(&plan.projectors, &[1, 0]).unwrap()),
            [0.5, 0.25, 0.]
        );
        let four = List::pack(&plan.projectors, &[0, 1, 2, 3, 4]).unwrap();
        assert_eq!(four.textures, [1, 2, 3, 4].map(TextureId));
        assert_eq!(four.data[4 + 2 * 20 + 16], 0.);
        assert!(List::pack(&plan.projectors, &[0; LIMIT]).is_ok());
        assert!(List::pack(&plan.projectors, &[0; LIMIT + 1]).is_err());
    }

    #[test]
    fn layout_limits_cover_classic_terrain_and_update_after_bind() {
        let mut limits = vk::PhysicalDeviceLimits {
            max_bound_descriptor_sets: 4,
            max_uniform_buffer_range: 16384,
            max_per_stage_descriptor_sampled_images: 27,
            max_descriptor_set_sampled_images: 27,
            max_per_stage_descriptor_uniform_buffers: 5,
            max_descriptor_set_uniform_buffers: 5,
            max_per_stage_descriptor_samplers: 5,
            max_descriptor_set_samplers: 5,
            max_per_stage_resources: 128,
            ..Default::default()
        };
        let mut idx = vk::PhysicalDeviceDescriptorIndexingProperties::default()
            .max_per_stage_descriptor_update_after_bind_uniform_buffers(3)
            .max_descriptor_set_update_after_bind_uniform_buffers(3)
            .max_per_stage_descriptor_update_after_bind_sampled_images(17000)
            .max_descriptor_set_update_after_bind_sampled_images(17000)
            .max_per_stage_update_after_bind_resources(17000);
        assert!(supported(&limits, &idx, false, false));
        limits.max_per_stage_descriptor_sampled_images = 23;
        assert!(!supported(&limits, &idx, false, false));
        assert!(supported(&limits, &idx, true, true));
        assert!(supported(&limits, &idx, false, true));
        idx.max_descriptor_set_update_after_bind_uniform_buffers = 2;
        assert!(!supported(&limits, &idx, false, true));
    }
}
