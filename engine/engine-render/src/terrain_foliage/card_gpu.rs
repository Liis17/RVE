//! Card graphics resources; draw recording is intentionally separate.
use super::card;
use crate::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pass {
    Prepass,
    Opaque,
    Sun,
    Local,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    Prepass,
    Opaque,
    Equal,
    Sun,
    Local,
}
pub fn select(pass: Pass, prepass: bool, occlusion: bool) -> Variant {
    match pass {
        Pass::Prepass => Variant::Prepass,
        Pass::Opaque if prepass || occlusion => Variant::Equal,
        Pass::Opaque => Variant::Opaque,
        Pass::Sun => Variant::Sun,
        Pass::Local => Variant::Local,
    }
}
pub fn depth_compare(variant: Variant) -> vk::CompareOp {
    match variant {
        Variant::Equal => vk::CompareOp::EQUAL,
        Variant::Opaque => vk::CompareOp::LESS_OR_EQUAL,
        _ => vk::CompareOp::LESS,
    }
}
#[derive(Default)]
pub(crate) struct CardPipelines {
    pub(crate) set_layout: Option<vk::DescriptorSetLayout>,
    pub(crate) layout: Option<vk::PipelineLayout>,
    pub(crate) pipelines: Vec<vk::Pipeline>,
    pub(crate) geometry: Vec<DeviceBuffer>,
}
impl CardPipelines {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        self.geometry.clear();
        // SAFETY: teardown waits for all submitted uses.
        unsafe {
            for p in self.pipelines.drain(..) {
                device.destroy_pipeline(p, None);
            }
            if let Some(p) = self.layout.take() {
                device.destroy_pipeline_layout(p, None);
            }
            if let Some(p) = self.set_layout.take() {
                device.destroy_descriptor_set_layout(p, None);
            }
        }
    }
}
impl Renderer {
    pub(crate) fn create_card_pipelines(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        if self.terrains.cards.geometry.is_empty() {
            let vertex_bytes: Vec<u8> = card::VERTICES
                .iter()
                .flatten()
                .flat_map(|v| v.to_ne_bytes())
                .collect();
            let index_bytes: Vec<u8> = card::INDICES.iter().flat_map(|v| v.to_ne_bytes()).collect();
            let mut geometry = Vec::new();
            for (bytes, usage) in [
                (&vertex_bytes, vk::BufferUsageFlags::VERTEX_BUFFER),
                (&index_bytes, vk::BufferUsageFlags::INDEX_BUFFER),
            ] {
                let staging = HostBuffer::new(
                    self.instance()?,
                    &device,
                    self.physical_device,
                    vk::BufferUsageFlags::TRANSFER_SRC,
                    bytes,
                )?;
                let buffer = DeviceBuffer::new(
                    self.instance()?,
                    &device,
                    self.physical_device,
                    usage | vk::BufferUsageFlags::TRANSFER_DST,
                    bytes.len(),
                )?;
                self.submit_once(|command| {
                    let copy = [vk::BufferCopy::default().size(bytes.len() as u64)];
                    // SAFETY: staging and destination are live through the synchronous submission.
                    unsafe {
                        device.cmd_copy_buffer(command, staging.buffer, buffer.buffer, &copy)
                    };
                    let barriers = [vk::BufferMemoryBarrier2::default()
                        .src_stage_mask(vk::PipelineStageFlags2::COPY)
                        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                        .dst_stage_mask(vk::PipelineStageFlags2::VERTEX_INPUT)
                        .dst_access_mask(
                            vk::AccessFlags2::VERTEX_ATTRIBUTE_READ | vk::AccessFlags2::INDEX_READ,
                        )
                        .buffer(buffer.buffer)
                        .size(vk::WHOLE_SIZE)];
                    unsafe {
                        device.cmd_pipeline_barrier2(
                            command,
                            &vk::DependencyInfo::default().buffer_memory_barriers(&barriers),
                        )
                    };
                })?;
                geometry.push(buffer);
            }
            self.terrains.cards.geometry = geometry;
        }
        let bindings: Vec<_> = card::STORAGE_BINDINGS
            .into_iter()
            .map(|binding| {
                vk::DescriptorSetLayoutBinding::default()
                    .binding(binding)
                    .descriptor_count(1)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            })
            .collect();
        // SAFETY: bindings match foliage_card.glsl.
        let set = unsafe {
            device.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings),
                None,
            )
        }?;
        self.terrains.cards.set_layout = Some(set);
        let sets = [
            self.frame_set_layout()?,
            self.material_set_layout()?,
            self.environment_set_layout
                .ok_or(RenderError::InvalidState("environment layout missing"))?,
            set,
        ];
        let ranges = [vk::PushConstantRange::default()
            .size(size_of::<card::PushConstants>() as u32)
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)];
        // SAFETY: layouts and push range match the shader ABI.
        let layout = unsafe {
            device.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(&sets)
                    .push_constant_ranges(&ranges),
                None,
            )
        }?;
        self.terrains.cards.layout = Some(layout);
        self.build_cards(layout, false)
    }
    pub(crate) fn build_cards(
        &mut self,
        layout: vk::PipelineLayout,
        mrt: bool,
    ) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let mut created = Vec::new();
        let vertex = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_card.vert.spv")),
        )?;
        let sun = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_card.shadow.vert.spv")),
        )?;
        let local = ShaderModule::new(
            &device,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/foliage_card.shadow.local.vert.spv"
            )),
        )?;
        let bindless = self.bindless.is_some();
        let fragment = ShaderModule::new(
            &device,
            if mrt {
                material_shader!("foliage_card.frag.ssr")
            } else {
                material_shader!("foliage_card.frag")
            }
            .select(bindless),
        )?;
        let depth = ShaderModule::new(
            &device,
            material_shader!("foliage_card.depth.frag").select(bindless),
        )?;
        let bindings = [vk::VertexInputBindingDescription::default()
            .stride(20)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .format(vk::Format::R32G32B32_SFLOAT),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .offset(12)
                .format(vk::Format::R32G32_SFLOAT),
        ];
        let input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&bindings)
            .vertex_attribute_descriptions(&attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let samples = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        for pass in [
            Pass::Prepass,
            Pass::Opaque,
            Pass::Opaque,
            Pass::Sun,
            Pass::Local,
        ]
        .into_iter()
        .enumerate()
        {
            let (index, pass) = pass;
            let variant = select(pass, index == 2, false);
            let color = pass == Pass::Opaque;
            if mrt && !color {
                continue;
            }
            let shadow = matches!(pass, Pass::Sun | Pass::Local);
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(match pass {
                        Pass::Sun => sun.handle,
                        Pass::Local => local.handle,
                        _ => vertex.handle,
                    })
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(if color { fragment.handle } else { depth.handle })
                    .name(c"main"),
            ];
            let raster = vk::PipelineRasterizationStateCreateInfo::default()
                .polygon_mode(vk::PolygonMode::FILL)
                .cull_mode(vk::CullModeFlags::NONE)
                .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
                .line_width(1.0)
                .depth_bias_enable(shadow)
                .depth_bias_constant_factor(1.25)
                .depth_bias_slope_factor(1.75);
            let depth_state = vk::PipelineDepthStencilStateCreateInfo::default()
                .depth_test_enable(true)
                .depth_write_enable(true)
                .depth_compare_op(depth_compare(variant));
            let formats = if color {
                if mrt {
                    ssr::FORMATS.to_vec()
                } else {
                    vec![OFFSCREEN_FORMAT, VELOCITY_FORMAT]
                }
            } else {
                vec![]
            };
            let attachments: Vec<_> = formats
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    vk::PipelineColorBlendAttachmentState::default().color_write_mask(if i != 1 {
                        vk::ColorComponentFlags::RGBA
                    } else {
                        vk::ColorComponentFlags::R | vk::ColorComponentFlags::G
                    })
                })
                .collect();
            let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&attachments);
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .color_attachment_formats(&formats)
                .depth_attachment_format(DEPTH_FORMAT);
            let infos = [vk::GraphicsPipelineCreateInfo::default()
                .stages(&stages)
                .vertex_input_state(&input)
                .input_assembly_state(&assembly)
                .viewport_state(&viewport)
                .rasterization_state(&raster)
                .multisample_state(&samples)
                .depth_stencil_state(&depth_state)
                .color_blend_state(&blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering)];
            // SAFETY: live shader modules, layouts and matching rendering formats.
            match unsafe { device.create_graphics_pipelines(self.pipeline_cache()?, &infos, None) }
            {
                Ok(pipelines) => created.extend(pipelines),
                Err((pipelines, error)) => {
                    for p in pipelines.into_iter().chain(created) {
                        unsafe { device.destroy_pipeline(p, None) };
                    }
                    return Err(error.into());
                }
            }
        }
        if mrt {
            self.ssr.variants.extend(
                self.terrains.cards.pipelines[1..3]
                    .iter()
                    .copied()
                    .zip(created),
            );
        } else {
            self.terrains.cards.pipelines = created;
        }
        Ok(())
    }
}
// Owned by TerrainResource, so replacement and removal use the terrain retire fence.
pub(crate) fn materials(
    renderer: &Renderer,
    types: &[super::FoliageType],
) -> Result<Vec<(u8, GpuMaterial)>, RenderError> {
    types
        .iter()
        .filter(|ty| ty.kind == Some(super::FoliageKind::Card))
        .map(|ty| {
            renderer
                .upload_material(&Material {
                    base_color_texture: ty.texture,
                    double_sided: true,
                    ..Material::default()
                })
                .map(|material| (ty.id, material))
        })
        .collect()
}

pub(crate) struct CardSet {
    pub(crate) _set: vk::DescriptorSet,
    _pool: OwnedDescriptorPool,
    _types: HostBuffer,
}
impl CardSet {
    pub(crate) fn update_wind(
        &self,
        types: &[super::FoliageType],
        wind: super::Wind,
        time: f64,
        previous: crate::temporal_views::FoliageSnapshot,
        origin: ViewOrigin,
    ) -> Result<(), RenderError> {
        let angle = wind.direction.to_radians();
        let old_angle = previous.wind.direction.to_radians();
        let phase = super::wind::phase(wind, time, origin);
        let old_phase = super::wind::phase(previous.wind, previous.time, origin);
        for ty in types {
            let data = [
                angle.sin(),
                angle.cos(),
                wind.strength,
                wind.gust_strength,
                phase[0],
                phase[1],
            ];
            let bytes: Vec<u8> = data.into_iter().flat_map(f32::to_ne_bytes).collect();
            self._types
                .write_at(ty.id as usize * size_of::<card::TypeGpu>() + 32, &bytes)?;
            self._types.write_at(
                ty.id as usize * size_of::<card::TypeGpu>() + 28,
                &wind.gust_frequency.to_ne_bytes(),
            )?;
        }
        let old = [
            old_angle.sin(),
            old_angle.cos(),
            previous.wind.strength,
            previous.wind.gust_strength,
            old_phase[0],
            old_phase[1],
            previous.wind.gust_frequency,
        ];
        for ty in types {
            let bytes: Vec<u8> = old
                .into_iter()
                .chain([ty.billboard_distance])
                .flat_map(f32::to_ne_bytes)
                .collect();
            self._types
                .write_at(ty.id as usize * size_of::<card::TypeGpu>() + 64, &bytes)?;
        }
        Ok(())
    }

    pub(crate) fn new(
        renderer: &Renderer,
        terrain: &TerrainResource,
        candidates: vk::Buffer,
        list: vk::Buffer,
        ranges: vk::Buffer,
    ) -> Result<Self, RenderError> {
        let device = renderer.device()?;
        let mut bytes = vec![0; 256 * size_of::<card::TypeGpu>()];
        for ty in &terrain.foliage_types {
            let value = card::TypeGpu::from(ty);
            let offset = ty.id as usize * size_of::<card::TypeGpu>();
            for (dst, value) in bytes[offset..offset + size_of::<card::TypeGpu>()]
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(
                    value
                        .shape
                        .into_iter()
                        .chain(value.distance_cutoff)
                        .chain(value.wind)
                        .chain(value.wind_shape),
                )
            {
                dst.copy_from_slice(&value.to_ne_bytes());
            }
        }
        let types = HostBuffer::new(
            renderer.instance()?,
            device,
            renderer.physical_device,
            vk::BufferUsageFlags::STORAGE_BUFFER,
            &bytes,
        )?;
        let sizes = [vk::DescriptorPoolSize::default()
            .ty(vk::DescriptorType::STORAGE_BUFFER)
            .descriptor_count(4)];
        let pool = OwnedDescriptorPool::new(
            device,
            &vk::DescriptorPoolCreateInfo::default()
                .max_sets(1)
                .pool_sizes(&sizes),
        )?;
        let layouts = [renderer
            .terrains
            .cards
            .set_layout
            .ok_or(RenderError::InvalidState("card layout missing"))?];
        // SAFETY: pool sized for this layout.
        let set = unsafe {
            device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool.handle)
                    .set_layouts(&layouts),
            )
        }?[0];
        for (binding, (buffer, size)) in [
            (candidates, super::scatter::CANDIDATE_BYTES),
            (list, super::cull::ARENA_BYTES),
            (types.buffer, bytes.len()),
            (ranges, super::cull::RANGE_COUNT * 16),
        ]
        .into_iter()
        .enumerate()
        {
            let infos = [vk::DescriptorBufferInfo::default()
                .buffer(buffer)
                .range(size as u64)];
            // SAFETY: borrowed buffers outlive this pool; ranges fit allocations.
            unsafe {
                device.update_descriptor_sets(
                    &[vk::WriteDescriptorSet::default()
                        .dst_set(set)
                        .dst_binding(binding as u32)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&infos)],
                    &[],
                )
            };
        }
        Ok(Self {
            _set: set,
            _pool: pool,
            _types: types,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn card_sets_follow_terrain_retirement_and_release_before_buffers() {
        use std::{cell::RefCell, rc::Rc};
        struct Probe(&'static str, Rc<RefCell<Vec<&'static str>>>);
        impl Drop for Probe {
            fn drop(&mut self) {
                self.1.borrow_mut().push(self.0);
            }
        }
        struct TerrainModel {
            _set: Probe,
            _buffers: Probe,
        }
        let drops = Rc::new(RefCell::new(Vec::new()));
        let resource = TerrainModel {
            _set: Probe("set", drops.clone()),
            _buffers: Probe("buffers", drops.clone()),
        };
        let mut retired = crate::ui::RetireQueue::new(2);
        retired.retire(resource, 3);
        retired.slot_completed(0);
        retired.upload_completed(3);
        assert!(drops.borrow().is_empty());
        retired.slot_completed(1);
        assert_eq!(*drops.borrow(), ["set", "buffers"]);
        let replacement = TerrainModel {
            _set: Probe("replacement set", drops.clone()),
            _buffers: Probe("replacement buffers", drops.clone()),
        };
        retired.retire(replacement, 4);
        retired.slot_completed(0);
        retired.slot_completed(1);
        assert_eq!(drops.borrow().len(), 2);
        retired.upload_completed(4);
        assert_eq!(
            *drops.borrow(),
            ["set", "buffers", "replacement set", "replacement buffers"]
        );
    }
    #[test]
    fn pass_and_depth_selection() {
        for prepass in [false, true] {
            for occlusion in [false, true] {
                assert_eq!(
                    select(Pass::Opaque, prepass, occlusion),
                    if prepass || occlusion {
                        Variant::Equal
                    } else {
                        Variant::Opaque
                    }
                );
                for (pass, variant) in [
                    (Pass::Prepass, Variant::Prepass),
                    (Pass::Sun, Variant::Sun),
                    (Pass::Local, Variant::Local),
                ] {
                    assert_eq!(select(pass, prepass, occlusion), variant);
                    assert_eq!(depth_compare(variant), vk::CompareOp::LESS);
                }
            }
        }
        assert_eq!(depth_compare(Variant::Opaque), vk::CompareOp::LESS_OR_EQUAL);
        assert_eq!(depth_compare(Variant::Equal), vk::CompareOp::EQUAL);
    }
}

/// Pure routing: main list is shared by early depth and opaque; late depth has no cards.
pub(crate) fn draw_route(
    pass: Pass,
    early: bool,
    casts_shadow: bool,
    layer: usize,
    sun: usize,
    local: usize,
) -> Option<(usize, usize)> {
    match pass {
        Pass::Prepass => early.then_some((0, 0)),
        Pass::Opaque => Some((0, 0)),
        Pass::Sun => (casts_shadow && layer < sun).then_some((1 + layer, layer)),
        Pass::Local => (casts_shadow && layer < local).then_some((1 + sun + layer, layer)),
    }
}
/// Whether a part takes part in a pass, see [`Draw::cascades`].
pub(crate) fn draws_part(pass: Pass, layer: usize, cascades: &std::ops::Range<usize>) -> bool {
    match pass {
        Pass::Sun => cascades.contains(&layer),
        _ => cascades.start == 0,
    }
}
pub(crate) struct Draw {
    pub(crate) type_id: u8,
    pub(crate) casts_shadow: bool,
    pub(crate) sun_count: usize,
    pub(crate) local_count: usize,
    pub(crate) set: vk::DescriptorSet,
    pub(crate) material: vk::DescriptorSet,
    pub(crate) material_index: u32,
    pub(crate) indirect: vk::Buffer,
    pub(crate) part_count: usize,
    pub(crate) command_index: usize,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) pipelines: [vk::Pipeline; 5],
    pub(crate) vertices: vk::Buffer,
    /// Wind stream of a part drawn by the tree shader.
    pub(crate) tree: Option<vk::Buffer>,
    /// Set for pipelines with a dynamic cull mode.
    pub(crate) cull_mode: Option<vk::CullModeFlags>,
    /// Cascades in which the part casts its shadow; one that skips the first is only drawn there.
    pub(crate) cascades: std::ops::Range<usize>,
    /// The billboard of the type, drawn from its far list.
    pub(crate) far: bool,
    pub(crate) indices: vk::Buffer,
}
#[cfg(test)]
mod routing_tests {
    use super::*;
    #[test]
    fn every_cascade_gets_one_form_of_the_near_mesh() {
        let (mesh, simplified) = (0..1, 1..usize::MAX);
        for layer in 0..4 {
            assert_eq!(draws_part(Pass::Sun, layer, &mesh), layer == 0);
            assert_eq!(draws_part(Pass::Sun, layer, &simplified), layer != 0);
            assert!(draws_part(Pass::Sun, layer, &(0..usize::MAX)));
            // Simplified parts never show up in the view or in shadows of local lights.
            for pass in [Pass::Prepass, Pass::Opaque, Pass::Local] {
                assert!(draws_part(pass, layer, &mesh));
                assert!(!draws_part(pass, layer, &simplified));
            }
        }
    }
    #[test]
    fn main_early_only_and_shadow_casters() {
        for caster in [false, true] {
            assert_eq!(
                draw_route(Pass::Prepass, true, caster, 0, 4, 8),
                Some((0, 0))
            );
            assert_eq!(draw_route(Pass::Prepass, false, caster, 0, 4, 8), None);
            assert_eq!(
                draw_route(Pass::Opaque, false, caster, 0, 4, 8),
                Some((0, 0))
            );
            for layer in 0..4 {
                assert_eq!(
                    draw_route(Pass::Sun, true, caster, layer, 4, 8),
                    caster.then_some((1 + layer, layer))
                );
            }
            for layer in 0..8 {
                assert_eq!(
                    draw_route(Pass::Local, true, caster, layer, 4, 8),
                    caster.then_some((5 + layer, layer))
                );
            }
        }
        assert_eq!(draw_route(Pass::Sun, true, true, 4, 4, 8), None);
        assert_eq!(draw_route(Pass::Local, true, true, 8, 4, 8), None);
    }
}
