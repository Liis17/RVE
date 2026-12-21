//! Static mesh foliage graphics resources; draw recording is intentionally separate.
use super::card;
use crate::*;

use super::card_gpu::{Pass, depth_compare, select};
#[derive(Default)]
pub(crate) struct MeshPipelines {
    pub(crate) set_layout: Option<vk::DescriptorSetLayout>,
    pub(crate) layout: Option<vk::PipelineLayout>,
    pub(crate) pipelines: Vec<vk::Pipeline>,
}
impl MeshPipelines {
    pub(crate) fn destroy(&mut self, device: &ash::Device) {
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
        let vertex = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.vert.spv")),
        )?;
        let sun = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.shadow.vert.spv")),
        )?;
        let local = ShaderModule::new(
            &device,
            include_bytes!(concat!(
                env!("OUT_DIR"),
                "/foliage_mesh.shadow.local.vert.spv"
            )),
        )?;
        let fragment = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.frag.spv")),
        )?;
        let depth = ShaderModule::new(
            &device,
            include_bytes!(concat!(env!("OUT_DIR"), "/foliage_mesh.depth.frag.spv")),
        )?;
        let bindings = [vk::VertexInputBindingDescription::default()
            .stride(size_of::<Vertex>() as u32)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let attributes: Vec<_> = [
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
                vec![OFFSCREEN_FORMAT, VELOCITY_FORMAT]
            } else {
                vec![]
            };
            let attachments: Vec<_> = formats
                .iter()
                .enumerate()
                .map(|(i, _)| {
                    vk::PipelineColorBlendAttachmentState::default().color_write_mask(if i == 0 {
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
                Ok(pipelines) => self.terrains.meshes.pipelines.extend(pipelines),
                Err((pipelines, error)) => {
                    for p in pipelines {
                        unsafe { device.destroy_pipeline(p, None) };
                    }
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }
}
