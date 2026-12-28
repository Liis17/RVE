//! Static mesh foliage graphics resources; draw recording is intentionally separate.
use super::card;
use crate::*;

use super::card_gpu::{Pass, depth_compare, select};
#[derive(Default)]
pub(crate) struct MeshPipelines {
    pub(crate) set_layout: Option<vk::DescriptorSetLayout>,
    pub(crate) layout: Option<vk::PipelineLayout>,
    pub(crate) pipelines: Vec<vk::Pipeline>,
    /// Same variants for parts drawn by the tree shader; empty until a terrain needs them.
    pub(crate) tree_pipelines: Vec<vk::Pipeline>,
    /// Static and tree variants for types with billboards, for their meshes and billboards.
    pub(crate) transition: [Vec<vk::Pipeline>; 2],
}
impl MeshPipelines {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: teardown waits for all submitted uses.
        unsafe {
            for p in self
                .pipelines
                .drain(..)
                .chain(self.tree_pipelines.drain(..))
                .chain(self.transition.iter_mut().flat_map(|p| p.drain(..)))
            {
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
/// Index in the pipelines of trees with billboards.
pub(crate) const SHADOW_PART_PIPELINE: usize = 5;
struct FoliageMeshShaders {
    vertex: &'static [u8],
    sun: &'static [u8],
    local: &'static [u8],
    fragment: MaterialShader,
    ssr: MaterialShader,
    prepass: MaterialShader,
    /// Fragment stage of both shadow passes.
    shadow: MaterialShader,
    /// Reads the [`TreeVertex`] stream from binding 1.
    tree: bool,
    /// Set per draw instead of drawing both sides.
    dynamic_cull: bool,
    /// Vertex stage of an additional sun pipeline without a fragment stage, for `shadow_parts`.
    shadow_part: Option<&'static [u8]>,
}
const STATIC_SHADERS: FoliageMeshShaders = FoliageMeshShaders {
    vertex: include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.vert.spv")),
    sun: include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.shadow.vert.spv")),
    local: include_bytes!(concat!(
        env!("OUT_DIR"),
        "/foliage_mesh.shadow.local.vert.spv"
    )),
    fragment: material_shader!("foliage_mesh.frag"),
    ssr: material_shader!("foliage_mesh.frag.ssr"),
    prepass: SHADOW_MASK_SHADER,
    shadow: SHADOW_MASK_SHADER,
    tree: false,
    dynamic_cull: false,
    shadow_part: None,
};
const TREE_SHADERS: FoliageMeshShaders = FoliageMeshShaders {
    vertex: include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.tree.vert.spv")),
    sun: include_bytes!(concat!(
        env!("OUT_DIR"),
        "/foliage_mesh.tree.shadow.vert.spv"
    )),
    local: include_bytes!(concat!(
        env!("OUT_DIR"),
        "/foliage_mesh.tree.shadow.local.vert.spv"
    )),
    fragment: material_shader!("foliage_mesh.tree.frag"),
    ssr: material_shader!("foliage_mesh.tree.frag.ssr"),
    prepass: material_shader!("foliage_mesh.tree.depth.frag"),
    shadow: SHADOW_MASK_SHADER,
    tree: true,
    dynamic_cull: true,
    shadow_part: None,
};
/// Shadow vertex stages are shared; the fragment stage dithers between the mesh and its billboard.
const TRANSITION_SHADERS: [FoliageMeshShaders; 2] = [
    FoliageMeshShaders {
        vertex: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/foliage_mesh.transition.vert.spv"
        )),
        fragment: material_shader!("foliage_mesh.transition.frag"),
        ssr: material_shader!("foliage_mesh.transition.frag.ssr"),
        prepass: material_shader!("foliage_mesh.transition.depth.frag"),
        shadow: TRANSITION_SHADOW_SHADER,
        dynamic_cull: true,
        ..STATIC_SHADERS
    },
    FoliageMeshShaders {
        vertex: include_bytes!(concat!(
            env!("OUT_DIR"),
            "/foliage_mesh.transition.tree.vert.spv"
        )),
        fragment: material_shader!("foliage_mesh.transition.tree.frag"),
        ssr: material_shader!("foliage_mesh.transition.tree.frag.ssr"),
        prepass: material_shader!("foliage_mesh.transition.tree.depth.frag"),
        shadow: TRANSITION_SHADOW_SHADER,
        shadow_part: Some(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/foliage_mesh.tree.shadow.part.vert.spv"
        ))),
        ..TREE_SHADERS
    },
];
const TRANSITION_SHADOW_SHADER: MaterialShader =
    material_shader!("foliage_mesh.transition.shadow.frag");
/// Coverage and a plain alpha test, the same in the shadows of a Mesh Renderer tree.
const SHADOW_MASK_SHADER: MaterialShader = material_shader!("foliage_mesh.depth.frag");

pub(crate) fn vertex_input(
    tree: bool,
) -> (
    Vec<vk::VertexInputBindingDescription>,
    Vec<vk::VertexInputAttributeDescription>,
) {
    let binding = |binding, stride: usize| {
        vk::VertexInputBindingDescription::default()
            .binding(binding)
            .stride(stride as u32)
            .input_rate(vk::VertexInputRate::VERTEX)
    };
    let mut bindings = vec![binding(0, size_of::<Vertex>())];
    let mut attributes: Vec<_> = [
        (0, 0, vk::Format::R32G32B32_SFLOAT),
        (1, 12, vk::Format::R32G32B32_SFLOAT),
        (2, 24, vk::Format::R32G32_SFLOAT),
        (3, 32, vk::Format::R32G32B32_SFLOAT),
        (16, 44, vk::Format::R32G32B32A32_SFLOAT),
    ]
    .into_iter()
    .map(|(location, offset, format)| {
        vk::VertexInputAttributeDescription::default()
            .location(location)
            .offset(offset)
            .format(format)
    })
    .collect();
    if tree {
        bindings.push(binding(1, size_of::<TreeVertex>()));
        attributes.push(
            vk::VertexInputAttributeDescription::default()
                .location(4)
                .binding(1)
                .format(vk::Format::R32G32B32_SFLOAT),
        );
    }
    (bindings, attributes)
}
impl Renderer {
    pub(crate) fn create_foliage_mesh_pipelines(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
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
        self.terrains.meshes.set_layout = Some(set);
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
        self.terrains.meshes.layout = Some(layout);
        self.terrains.meshes.pipelines =
            self.build_foliage_mesh_pipelines(&STATIC_SHADERS, false)?;
        Ok(())
    }

    /// Tree pipelines are created with the first terrain that has tree foliage, never in a frame.
    pub(crate) fn ensure_foliage_tree_pipelines(&mut self) -> Result<(), RenderError> {
        if self.terrains.meshes.tree_pipelines.is_empty() {
            self.terrains.meshes.tree_pipelines =
                self.build_foliage_mesh_pipelines(&TREE_SHADERS, false)?;
        }
        Ok(())
    }

    /// Same rule as for trees: created with the first terrain that has billboards.
    pub(crate) fn ensure_foliage_transition_pipelines(&mut self) -> Result<(), RenderError> {
        for (index, shaders) in TRANSITION_SHADERS.iter().enumerate() {
            if self.terrains.meshes.transition[index].is_empty() {
                self.terrains.meshes.transition[index] =
                    self.build_foliage_mesh_pipelines(shaders, false)?;
            }
        }
        Ok(())
    }

    pub(crate) fn ensure_ssr_foliage(&mut self) -> Result<(), RenderError> {
        let meshes = &self.terrains.meshes;
        for (original, shaders) in [
            (&meshes.pipelines, &STATIC_SHADERS),
            (&meshes.tree_pipelines, &TREE_SHADERS),
            (&meshes.transition[0], &TRANSITION_SHADERS[0]),
            (&meshes.transition[1], &TRANSITION_SHADERS[1]),
        ] {
            if !original.is_empty() && !self.ssr.variants.contains_key(&original[1]) {
                let pipelines = self.build_foliage_mesh_pipelines(shaders, true)?;
                self.ssr
                    .variants
                    .extend(original[1..3].iter().copied().zip(pipelines));
            }
        }
        Ok(())
    }
    /// One pipeline per `card_gpu::Variant`, in its order, then the one for `shadow_parts`.
    fn build_foliage_mesh_pipelines(
        &self,
        shaders: &FoliageMeshShaders,
        mrt: bool,
    ) -> Result<Vec<vk::Pipeline>, RenderError> {
        let device = self.device()?;
        let layout = self
            .terrains
            .meshes
            .layout
            .ok_or(RenderError::InvalidState("foliage mesh layout missing"))?;
        let bindless = self.bindless.is_some();
        let vertex = ShaderModule::new(device, shaders.vertex)?;
        let sun = ShaderModule::new(device, shaders.sun)?;
        let local = ShaderModule::new(device, shaders.local)?;
        let fragment = ShaderModule::new(
            device,
            if mrt { shaders.ssr } else { shaders.fragment }.select(bindless),
        )?;
        let prepass = ShaderModule::new(device, shaders.prepass.select(bindless))?;
        let shadow_mask = ShaderModule::new(device, shaders.shadow.select(bindless))?;
        let shadow_part = shaders
            .shadow_part
            .map(|code| ShaderModule::new(device, code))
            .transpose()?;
        let (bindings, attributes) = vertex_input(shaders.tree);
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
        // Bark is single-sided and leaves are double-sided, so trees set the cull mode per draw;
        // both sides of a billboard are separate planes with their own normals.
        let states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::CULL_MODE,
        ];
        let states = &states[..if shaders.dynamic_cull { 3 } else { 2 }];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(states);
        let mut created = Vec::new();
        for pass in [
            Pass::Prepass,
            Pass::Opaque,
            Pass::Opaque,
            Pass::Sun,
            Pass::Local,
        ]
        .into_iter()
        .chain(shadow_part.is_some().then_some(Pass::Sun))
        .enumerate()
        {
            let (index, pass) = pass;
            let variant = select(pass, index == 2, false);
            let color = pass == Pass::Opaque;
            if mrt && !color {
                continue;
            }
            let shadow = matches!(pass, Pass::Sun | Pass::Local);
            let part = shadow_part
                .as_ref()
                .filter(|_| index == SHADOW_PART_PIPELINE);
            let stages = [
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::VERTEX)
                    .module(match pass {
                        Pass::Sun => part.unwrap_or(&sun).handle,
                        Pass::Local => local.handle,
                        _ => vertex.handle,
                    })
                    .name(c"main"),
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(match pass {
                        Pass::Prepass => prepass.handle,
                        Pass::Opaque => fragment.handle,
                        Pass::Sun | Pass::Local => shadow_mask.handle,
                    })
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
                .stages(&stages[..if part.is_some() { 1 } else { 2 }])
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
                        // SAFETY: none of these pipelines was used.
                        unsafe { device.destroy_pipeline(p, None) };
                    }
                    return Err(error.into());
                }
            }
        }
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn static_and_tree_variants_are_distinct_spirv() {
        for bindless in [false, true] {
            let set = |s: &FoliageMeshShaders| {
                [
                    s.vertex,
                    s.sun,
                    s.local,
                    s.fragment.select(bindless),
                    s.prepass.select(bindless),
                ]
            };
            for (plain, tree) in set(&STATIC_SHADERS).into_iter().zip(set(&TREE_SHADERS)) {
                for shader in [plain, tree] {
                    let words = ash::util::read_spv(&mut std::io::Cursor::new(shader)).unwrap();
                    assert_eq!(words[0], 0x0723_0203);
                }
                assert_ne!(plain, tree);
            }
            let shadow_mask = SHADOW_MASK_SHADER.select(bindless);
            assert_eq!(STATIC_SHADERS.prepass.select(bindless), shadow_mask);
            for (transition, plain) in TRANSITION_SHADERS
                .iter()
                .zip([&STATIC_SHADERS, &TREE_SHADERS])
            {
                assert_eq!(set(transition)[1..3], set(plain)[1..3]);
                for stage in [0, 3, 4] {
                    assert_ne!(set(transition)[stage], set(plain)[stage]);
                }
                assert_ne!(
                    transition.shadow.select(bindless),
                    plain.shadow.select(bindless)
                );
            }
        }
    }
}
