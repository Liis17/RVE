//! Конвейеры сцены: меши, surface-шейдеры, тени, skybox, кластеры и скиннинг.

use super::MeshShaders;
use crate::terrain_gpu::TerrainPipelines;
use crate::*;

impl Renderer {
    pub(crate) fn create_terrain_pipelines(&mut self) -> Result<(), RenderError> {
        self.create_card_pipelines()?;
        self.create_foliage_mesh_pipelines()?;
        self.create_terrain_patch_buffers()?;
        let device = self.device()?.clone();
        let set_layouts = [
            self.frame_set_layout()?,
            self.terrains.set_layout.ok_or(RenderError::InvalidState(
                "terrain descriptor layout отсутствует",
            ))?,
            self.environment_set_layout
                .ok_or(RenderError::InvalidState(
                    "environment descriptor layout отсутствует",
                ))?,
        ];
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(32)];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_ranges);
        let layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        self.terrains.pipeline_layout = Some(layout);

        self.build_terrain_pipelines(layout, false, false)
    }
    pub(crate) fn build_terrain_pipelines(
        &mut self,
        layout: vk::PipelineLayout,
        mrt: bool,
        projected: bool,
    ) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let main_vertex = ShaderModule::new(&device, TERRAIN_VERTEX_SHADER)?;
        let main_fragment = ShaderModule::new(
            &device,
            if projected && mrt {
                include_bytes!(concat!(env!("OUT_DIR"), "/mesh.frag.terrain.ssr.decal.spv"))
            } else if projected {
                include_bytes!(concat!(env!("OUT_DIR"), "/mesh.frag.terrain.decal.spv"))
            } else if mrt {
                include_bytes!(concat!(env!("OUT_DIR"), "/mesh.frag.terrain.ssr.spv"))
            } else {
                TERRAIN_FRAGMENT_SHADER
            },
        )?;
        let wireframe_fragment = ShaderModule::new(&device, WIREFRAME_FRAGMENT_SHADER)?;
        let shadow_vertex = ShaderModule::new(&device, TERRAIN_SHADOW_VERTEX_SHADER)?;
        let local_shadow_vertex = ShaderModule::new(&device, TERRAIN_LOCAL_SHADOW_VERTEX_SHADER)?;
        let vertex_stage = |module| {
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(module)
                .name(c"main")
        };
        let fragment_stage = |module| {
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(module)
                .name(c"main")
        };
        let opaque_stages = [
            vertex_stage(main_vertex.handle),
            fragment_stage(main_fragment.handle),
        ];
        let wireframe_stages = [
            vertex_stage(main_vertex.handle),
            fragment_stage(wireframe_fragment.handle),
        ];
        let prepass_stages = [vertex_stage(main_vertex.handle)];
        let shadow_stages = [vertex_stage(shadow_vertex.handle)];
        let local_shadow_stages = [vertex_stage(local_shadow_vertex.handle)];
        let vertex_bindings = [vk::VertexInputBindingDescription::default()
            .binding(0)
            .stride(size_of::<[f32; 2]>() as u32)
            .input_rate(vk::VertexInputRate::VERTEX)];
        let vertex_attributes = [vk::VertexInputAttributeDescription::default()
            .location(0)
            .binding(0)
            .format(vk::Format::R32G32_SFLOAT)
            .offset(0)];
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_bindings)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let shadow_rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .depth_bias_enable(true)
            .depth_bias_constant_factor(1.25)
            .depth_bias_slope_factor(1.75)
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::NONE)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let wireframe_rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .depth_bias_enable(true)
            .depth_bias_constant_factor(-1.0)
            .depth_bias_slope_factor(-1.0)
            .polygon_mode(vk::PolygonMode::LINE)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let dynamic_states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::CULL_MODE,
            vk::DynamicState::FRONT_FACE,
        ];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let color_formats = [OFFSCREEN_FORMAT, VELOCITY_FORMAT];
        let color_blend = [
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G),
        ];
        let wireframe_blend = [
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::empty()),
        ];
        let overdraw_blend = [
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE)
                .color_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::R),
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::empty()),
        ];
        let no_color = vk::PipelineColorBlendStateCreateInfo::default();
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&color_blend);
        let overdraw_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&overdraw_blend);
        let less_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS);
        let equal_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::EQUAL);
        let lequal_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let overdraw_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let wireframe_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(false)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let mut opaque_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut equal_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut overdraw_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut prepass_rendering =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH_FORMAT);
        let mut shadow_rendering =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH_FORMAT);
        let mut local_shadow_rendering =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH_FORMAT);
        let infos = [
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&lequal_depth)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut opaque_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&equal_depth)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut equal_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&overdraw_depth)
                .color_blend_state(&overdraw_blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut overdraw_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&prepass_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&less_depth)
                .color_blend_state(&no_color)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut prepass_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&shadow_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&shadow_rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&less_depth)
                .color_blend_state(&no_color)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut shadow_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&local_shadow_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&shadow_rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&less_depth)
                .color_blend_state(&no_color)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut local_shadow_rendering),
        ];
        if projected {
            let pair = self.projected_pair(&infos[..2], mrt)?;
            self.decals
                .pipelines
                .insert((decals::Kind::Terrain, mrt), pair);
            return Ok(());
        }
        if mrt {
            let original = self.terrains.pipelines.as_ref().unwrap();
            let variants = ssr::variants(&device, self.pipeline_cache()?, &infos[..2])?;
            self.ssr
                .variants
                .extend([original.opaque, original.equal].into_iter().zip(variants));
            return Ok(());
        }
        let mut pipelines =
            match unsafe { device.create_graphics_pipelines(self.pipeline_cache()?, &infos, None) }
            {
                Ok(pipelines) => pipelines,
                Err((pipelines, error)) => {
                    for pipeline in pipelines {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    return Err(RenderError::Vulkan(error));
                }
            };
        if pipelines.len() != 6 {
            for pipeline in pipelines {
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
            return Err(RenderError::InvalidState(
                "terrain pipelines не созданы полностью",
            ));
        }
        let prepass = pipelines.remove(3);
        let shadow = pipelines.remove(3);
        let local_shadow = pipelines.remove(3);
        let opaque = pipelines.remove(0);
        let equal = pipelines.remove(0);
        let overdraw = pipelines.remove(0);
        let wireframe = if self.capabilities.wireframe {
            let mut rendering = vk::PipelineRenderingCreateInfo::default()
                .color_attachment_formats(&color_formats)
                .depth_attachment_format(DEPTH_FORMAT);
            let wireframe_color_blend =
                vk::PipelineColorBlendStateCreateInfo::default().attachments(&wireframe_blend);
            let info = [vk::GraphicsPipelineCreateInfo::default()
                .stages(&wireframe_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport)
                .rasterization_state(&wireframe_rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&wireframe_depth)
                .color_blend_state(&wireframe_color_blend)
                .dynamic_state(&dynamic)
                .layout(layout)
                .push_next(&mut rendering)];
            let mut optional = match unsafe {
                device.create_graphics_pipelines(self.pipeline_cache()?, &info, None)
            } {
                Ok(pipelines) => pipelines,
                Err((pipelines, error)) => {
                    for pipeline in pipelines {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    for pipeline in [prepass, shadow, local_shadow, opaque, equal, overdraw] {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    return Err(RenderError::Vulkan(error));
                }
            };
            match optional.pop() {
                Some(pipeline) => Some(pipeline),
                None => {
                    for pipeline in [prepass, shadow, local_shadow, opaque, equal, overdraw] {
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    return Err(RenderError::InvalidState(
                        "terrain wireframe pipeline не создан",
                    ));
                }
            }
        } else {
            None
        };
        self.terrains.pipelines = Some(TerrainPipelines {
            prepass,
            opaque,
            equal,
            overdraw,
            wireframe,
            shadow,
            local_shadow,
        });
        Ok(())
    }

    pub(crate) fn create_cluster_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let cache = self.pipeline_cache()?;
        let set_layouts = [self.frame_set_layout()?];
        let layout_info = vk::PipelineLayoutCreateInfo::default().set_layouts(&set_layouts);
        let layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        self.cluster_pipeline_layout = Some(layout);
        self.cluster_pipeline = Some(create_compute_pipeline(
            &device,
            cache,
            layout,
            CLUSTER_COMPUTE_SHADER,
        )?);
        Ok(())
    }

    /// Compute-пайплайн skinning: четыре storage-буфера в наборе 0 и `vertex_count` в push constant.
    pub(crate) fn create_skin_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let cache = self.pipeline_cache()?;
        let bindings: [vk::DescriptorSetLayoutBinding<'_>; 4] = std::array::from_fn(|binding| {
            vk::DescriptorSetLayoutBinding::default()
                .binding(binding as u32)
                .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::COMPUTE)
        });
        let set_info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
        // SAFETY: the layout describes four storage buffers used only by the skin compute shader.
        let set_layout = unsafe { device.create_descriptor_set_layout(&set_info, None) }?;
        self.skin_set_layout = Some(set_layout);
        let push_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::COMPUTE)
            .offset(0)
            .size(size_of::<u32>() as u32)];
        let set_layouts = [set_layout];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_ranges);
        // SAFETY: the set layout and push constant range are valid for this pipeline layout.
        let layout = unsafe { device.create_pipeline_layout(&layout_info, None) }?;
        self.skin_pipeline_layout = Some(layout);
        self.skin_pipeline = Some(create_compute_pipeline(
            &device,
            cache,
            layout,
            SKIN_COMPUTE_SHADER,
        )?);
        Ok(())
    }

    pub(crate) fn create_mesh_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let push_constant_ranges = [vk::PushConstantRange::default()
            .stage_flags(vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT)
            .offset(0)
            .size(PUSH_CONSTANTS_SIZE as u32)];
        let set_layouts = [
            self.frame_set_layout()?,
            self.material_set_layout()?,
            self.environment_set_layout
                .ok_or(RenderError::InvalidState(
                    "environment descriptor layout отсутствует",
                ))?,
        ];
        let layout_info = vk::PipelineLayoutCreateInfo::default()
            .set_layouts(&set_layouts)
            .push_constant_ranges(&push_constant_ranges);
        // SAFETY: device selection checks the required push-constant range before device creation.
        self.pipeline_layout = Some(unsafe { device.create_pipeline_layout(&layout_info, None) }?);
        let bindless = self.bindless.is_some();
        let pipelines = self.build_mesh_pipelines(
            &MeshShaders {
                vertex: MESH_VERTEX_SHADER.select(bindless),
                opaque: MESH_OPAQUE_FRAGMENT_SHADER.select(bindless),
                mask: MESH_MASK_FRAGMENT_SHADER.select(bindless),
                blend: MESH_BLEND_FRAGMENT_SHADER.select(bindless),
                second_stream_stride: size_of::<Vertex>(),
            },
            false,
            None,
        )?;
        self.pipeline = Some(pipelines.opaque);
        self.mask_pipeline = Some(pipelines.mask);
        self.blend_pipeline = Some(pipelines.blend);
        self.overdraw_pipeline = Some(pipelines.overdraw);
        self.opaque_equal_pipeline = Some(pipelines.opaque_equal);
        self.prepass_pipeline = Some(pipelines.prepass);
        self.wireframe_pipeline = pipelines.wireframe;
        Ok(())
    }

    /// Пайплайны шейдера деревьев. Создаются вместе с первым мешем дерева, а не в кадре:
    /// проект без деревьев за них не платит.
    pub(crate) fn ensure_tree_pipelines(&mut self) -> Result<(), RenderError> {
        if self.tree_pipelines.is_some() {
            return Ok(());
        }
        let device = self.device()?;
        let cache = self.pipeline_cache()?;
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        let bindless = self.bindless.is_some();
        let scene = self.build_mesh_pipelines(
            &MeshShaders {
                vertex: TREE_VERTEX_SHADER.select(bindless),
                opaque: TREE_OPAQUE_FRAGMENT_SHADER.select(bindless),
                mask: TREE_MASK_FRAGMENT_SHADER.select(bindless),
                blend: TREE_BLEND_FRAGMENT_SHADER.select(bindless),
                second_stream_stride: size_of::<TreeVertex>(),
            },
            false,
            None,
        )?;
        let shadow =
            |shader| create_shadow_graphics_pipeline(device, cache, layout, shader, true, bindless);
        let shadows = shadow(TREE_SHADOW_VERTEX_SHADER).and_then(|sun| {
            shadow(TREE_LOCAL_SHADOW_VERTEX_SHADER)
                .map(|local| (sun, local))
                .inspect_err(|_| {
                    // SAFETY: the pipeline was created above and never used.
                    unsafe { device.destroy_pipeline(sun, None) };
                })
        });
        let (shadow, local_shadow) = shadows.inspect_err(|_| scene.destroy(device))?;
        self.tree_pipelines = Some(TreePipelines {
            scene,
            shadow,
            local_shadow,
        });
        Ok(())
    }

    /// Собирает варианты одного меш-шейдера для всех проходов сцены.
    fn build_mesh_pipelines(
        &self,
        shaders: &MeshShaders<'_>,
        mrt: bool,
        projected: Option<vk::PipelineLayout>,
    ) -> Result<MeshPipelines, RenderError> {
        let device = self.device()?;
        let vertex_module = ShaderModule::new(device, shaders.vertex)?;
        let opaque_module = ShaderModule::new(device, shaders.opaque)?;
        let mask_module = ShaderModule::new(device, shaders.mask)?;
        let blend_module = ShaderModule::new(device, shaders.blend)?;
        let wireframe_module = ShaderModule::new(device, WIREFRAME_FRAGMENT_SHADER)?;
        let vertex_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vertex_module.handle)
            .name(c"main");
        let opaque_stages = [
            vertex_stage,
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(opaque_module.handle)
                .name(c"main"),
        ];
        let mask_stages = [
            vertex_stage,
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(mask_module.handle)
                .name(c"main"),
        ];
        let blend_stages = [
            vertex_stage,
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(blend_module.handle)
                .name(c"main"),
        ];
        let wireframe_stages = [
            vertex_stage,
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(wireframe_module.handle)
                .name(c"main"),
        ];
        // Binding 1 — позиции прошлого кадра для motion vectors; статический меш подаёт тот же буфер.
        // У дерева здесь данные ветра.
        let vertex_bindings = [
            vk::VertexInputBindingDescription::default()
                .binding(0)
                .stride(size_of::<Vertex>() as u32)
                .input_rate(vk::VertexInputRate::VERTEX),
            vk::VertexInputBindingDescription::default()
                .binding(1)
                .stride(shaders.second_stream_stride as u32)
                .input_rate(vk::VertexInputRate::VERTEX),
            instance_binding(MESH_INSTANCE_BINDING),
        ];
        let vertex_attributes = mesh_vertex_attributes();
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_bindings)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let velocity_write = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G);
        let blend_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            velocity_write,
        ];
        let color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
        let wireframe_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::empty()),
        ];
        let wireframe_color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&wireframe_attachments);
        let transparent_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B,
                ),
            velocity_write,
        ];
        let transparent_color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&transparent_attachments);
        let overdraw_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::ONE)
                .dst_color_blend_factor(vk::BlendFactor::ONE)
                .color_blend_op(vk::BlendOp::ADD)
                .color_write_mask(vk::ColorComponentFlags::R),
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::empty()),
        ];
        let overdraw_color_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&overdraw_attachments);
        let depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS);
        let transparent_depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(false)
            .depth_compare_op(vk::CompareOp::LESS);
        let overdraw_depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(false)
            .depth_write_enable(false);
        let opaque_equal_depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let prepass_depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS);
        let prepass_stages = [vertex_stage];
        let no_color_blend = vk::PipelineColorBlendStateCreateInfo::default();
        let wireframe_rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .depth_bias_enable(true)
            .depth_bias_constant_factor(-1.0)
            .depth_bias_slope_factor(-1.0)
            .polygon_mode(vk::PolygonMode::LINE)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let wireframe_depth_stencil = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(false)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let dynamic_states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::CULL_MODE,
            vk::DynamicState::FRONT_FACE,
        ];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let color_formats = [OFFSCREEN_FORMAT, VELOCITY_FORMAT];
        let mut opaque_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut mask_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut blend_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut overdraw_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut wireframe_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut opaque_equal_rendering_info = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut prepass_rendering_info =
            vk::PipelineRenderingCreateInfo::default().depth_attachment_format(DEPTH_FORMAT);
        let pipeline_layout = projected
            .or(self.pipeline_layout)
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        let pipeline_info = [
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth_stencil)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut opaque_rendering_info),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&mask_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&depth_stencil)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut mask_rendering_info),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&blend_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&transparent_depth_stencil)
                .color_blend_state(&transparent_color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut blend_rendering_info),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&overdraw_depth_stencil)
                .color_blend_state(&overdraw_color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut overdraw_rendering_info),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&opaque_equal_depth_stencil)
                .color_blend_state(&color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut opaque_equal_rendering_info),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&prepass_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&prepass_depth_stencil)
                .color_blend_state(&no_color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut prepass_rendering_info),
        ];
        if projected.is_some() {
            let [opaque, opaque_equal] =
                self.projected_pair(&[pipeline_info[0], pipeline_info[4]], mrt)?;
            return Ok(MeshPipelines {
                opaque,
                opaque_equal,
                mask: vk::Pipeline::null(),
                prepass: vk::Pipeline::null(),
                blend: vk::Pipeline::null(),
                overdraw: vk::Pipeline::null(),
                wireframe: None,
            });
        }
        if mrt {
            let v = ssr::variants(
                device,
                self.pipeline_cache()?,
                &[pipeline_info[0], pipeline_info[1], pipeline_info[4]],
            )?;
            return Ok(MeshPipelines {
                opaque: v[0],
                mask: v[1],
                opaque_equal: v[2],
                prepass: vk::Pipeline::null(),
                blend: vk::Pipeline::null(),
                overdraw: vk::Pipeline::null(),
                wireframe: None,
            });
        }
        // SAFETY: shader modules, layout and dynamic-rendering formats are valid for this device.
        let mut pipelines = match unsafe {
            device.create_graphics_pipelines(self.pipeline_cache()?, &pipeline_info, None)
        } {
            Ok(pipelines) => pipelines,
            Err((pipelines, error)) => {
                for pipeline in pipelines {
                    // SAFETY: these partial pipeline handles were returned by this device.
                    unsafe { device.destroy_pipeline(pipeline, None) };
                }
                return Err(RenderError::Vulkan(error));
            }
        };
        if pipelines.len() != 6 {
            for pipeline in pipelines {
                // SAFETY: these pipeline handles were returned by this device.
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
            return Err(RenderError::InvalidState(
                "mesh pipelines не созданы полностью",
            ));
        }
        let mut created = MeshPipelines {
            opaque: pipelines.remove(0),
            mask: pipelines.remove(0),
            blend: pipelines.remove(0),
            overdraw: pipelines.remove(0),
            opaque_equal: pipelines.remove(0),
            prepass: pipelines.remove(0),
            wireframe: None,
        };
        if self.capabilities.wireframe {
            let wireframe_info = [vk::GraphicsPipelineCreateInfo::default()
                .stages(&wireframe_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&wireframe_rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&wireframe_depth_stencil)
                .color_blend_state(&wireframe_color_blend)
                .dynamic_state(&dynamic_state)
                .layout(pipeline_layout)
                .push_next(&mut wireframe_rendering_info)];
            // SAFETY: the optional LINE pipeline uses the same live layout and dynamic-rendering formats.
            let mut wireframe_pipelines = match unsafe {
                device.create_graphics_pipelines(self.pipeline_cache()?, &wireframe_info, None)
            } {
                Ok(pipelines) => pipelines,
                Err((pipelines, error)) => {
                    for pipeline in pipelines {
                        // SAFETY: these partial pipeline handles were returned by this device.
                        unsafe { device.destroy_pipeline(pipeline, None) };
                    }
                    created.destroy(device);
                    return Err(RenderError::Vulkan(error));
                }
            };
            created.wireframe = wireframe_pipelines.pop();
            if created.wireframe.is_none() {
                created.destroy(device);
                return Err(RenderError::InvalidState("wireframe pipeline не создан"));
            }
        }
        Ok(created)
    }

    fn projected_pair(
        &self,
        infos: &[vk::GraphicsPipelineCreateInfo<'_>],
        mrt: bool,
    ) -> Result<[vk::Pipeline; 2], RenderError> {
        let device = self.device()?;
        let cache = self.pipeline_cache()?;
        let pair = if mrt {
            ssr::variants(device, cache, infos)?
        } else {
            // SAFETY: both opaque pipeline descriptions and their modules live through creation.
            unsafe { device.create_graphics_pipelines(cache, infos, None) }.map_err(
                |(partial, error)| {
                    for p in partial {
                        unsafe { device.destroy_pipeline(p, None) };
                    }
                    RenderError::Vulkan(error)
                },
            )?
        };
        Ok([pair[0], pair[1]])
    }

    pub(crate) fn build_decal_pipelines(
        &mut self,
        kind: decals::Kind,
        layout: vk::PipelineLayout,
        mrt: bool,
    ) -> Result<(), RenderError> {
        use decals::Kind;
        let bindless = self.bindless.is_some();
        let custom;
        let opaque: &[u8] = match kind {
            Kind::Terrain => return self.build_terrain_pipelines(layout, mrt, true),
            Kind::Mesh => if mrt { DECAL_SSR_OPAQUE } else { DECAL_OPAQUE }.select(bindless),
            Kind::Tree => if mrt { DECAL_SSR_TREE } else { DECAL_TREE }.select(bindless),
            Kind::Surface(id) => {
                let shader = self.surface_shaders[id.0].as_ref().unwrap();
                let compiled = surface_shader::compile_decal_surface(&shader.source, bindless, mrt)
                    .map_err(|e| RenderError::InvalidShader(e.to_string()))?;
                custom = spirv_bytes(&compiled);
                &custom
            }
        };
        let tree = kind == Kind::Tree;
        let shaders = MeshShaders {
            vertex: if tree {
                TREE_VERTEX_SHADER
            } else {
                MESH_VERTEX_SHADER
            }
            .select(bindless),
            opaque,
            mask: opaque,
            blend: opaque,
            second_stream_stride: if tree {
                size_of::<TreeVertex>()
            } else {
                size_of::<Vertex>()
            },
        };
        let p = self.build_mesh_pipelines(&shaders, mrt, Some(layout))?;
        self.decals
            .pipelines
            .insert((kind, mrt), [p.opaque, p.opaque_equal]);
        Ok(())
    }

    pub(crate) fn ensure_ssr_variants(&mut self) -> Result<(), RenderError> {
        let bindless = self.bindless.is_some();
        for tree in [false, true] {
            let (original, shaders) = if tree {
                let Some(t) = self.tree_pipelines.as_ref() else {
                    continue;
                };
                (
                    [t.scene.opaque, t.scene.mask, t.scene.opaque_equal],
                    MeshShaders {
                        vertex: TREE_VERTEX_SHADER.select(bindless),
                        opaque: SSR_TREE_OPAQUE_SHADER.select(bindless),
                        mask: SSR_TREE_MASK_SHADER.select(bindless),
                        blend: TREE_BLEND_FRAGMENT_SHADER.select(bindless),
                        second_stream_stride: size_of::<TreeVertex>(),
                    },
                )
            } else {
                (
                    [
                        self.pipeline.unwrap(),
                        self.mask_pipeline.unwrap(),
                        self.opaque_equal_pipeline.unwrap(),
                    ],
                    MeshShaders {
                        vertex: MESH_VERTEX_SHADER.select(bindless),
                        opaque: SSR_OPAQUE_SHADER.select(bindless),
                        mask: SSR_MASK_SHADER.select(bindless),
                        blend: MESH_BLEND_FRAGMENT_SHADER.select(bindless),
                        second_stream_stride: size_of::<Vertex>(),
                    },
                )
            };
            if !self.ssr.variants.contains_key(&original[0]) {
                let p = self.build_mesh_pipelines(&shaders, true, None)?;
                self.ssr.variants.extend(original.into_iter().zip([
                    p.opaque,
                    p.mask,
                    p.opaque_equal,
                ]));
            }
        }
        if let Some(t) = &self.terrains.pipelines
            && !self.ssr.variants.contains_key(&t.opaque)
        {
            self.build_terrain_pipelines(self.terrains.pipeline_layout.unwrap(), true, false)?;
        }
        if let Some(layout) = self.terrains.cards.layout
            && !self
                .ssr
                .variants
                .contains_key(&self.terrains.cards.pipelines[1])
        {
            self.build_cards(layout, true)?;
        }
        self.ensure_ssr_foliage()?;
        for index in 0..self.surface_shaders.len() {
            let Some(shader) = &self.surface_shaders[index] else {
                continue;
            };
            if shader.ssr.is_some() {
                continue;
            }
            let compiled = surface_shader::compile_surface_variant(&shader.source, bindless, true)
                .map_err(|e| RenderError::InvalidShader(e.to_string()))?;
            let pipelines = self.create_surface_pipelines(&compiled, true)?;
            self.surface_shaders[index].as_mut().unwrap().ssr = Some(pipelines);
        }
        Ok(())
    }
    pub(crate) fn create_surface_pipelines(
        &self,
        compiled: &CompiledSurfaceShader,
        mrt: bool,
    ) -> Result<SurfacePipelines, RenderError> {
        let device = self.device()?;
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        let vertex_module =
            ShaderModule::new(device, MESH_VERTEX_SHADER.select(self.bindless.is_some()))?;
        let opaque_bytes = spirv_bytes(&compiled.opaque);
        let mask_bytes = spirv_bytes(&compiled.mask);
        let blend_bytes = spirv_bytes(&compiled.blend);
        let opaque_module = ShaderModule::new(device, &opaque_bytes)?;
        let mask_module = ShaderModule::new(device, &mask_bytes)?;
        let blend_module = ShaderModule::new(device, &blend_bytes)?;
        let vertex_stage = vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vertex_module.handle)
            .name(c"main");
        let stages = |module| {
            [
                vertex_stage,
                vk::PipelineShaderStageCreateInfo::default()
                    .stage(vk::ShaderStageFlags::FRAGMENT)
                    .module(module)
                    .name(c"main"),
            ]
        };
        let opaque_stages = stages(opaque_module.handle);
        let mask_stages = stages(mask_module.handle);
        let blend_stages = stages(blend_module.handle);
        let vertex_bindings = [
            vk::VertexInputBindingDescription::default()
                .binding(0)
                .stride(size_of::<Vertex>() as u32)
                .input_rate(vk::VertexInputRate::VERTEX),
            vk::VertexInputBindingDescription::default()
                .binding(1)
                .stride(size_of::<Vertex>() as u32)
                .input_rate(vk::VertexInputRate::VERTEX),
            instance_binding(MESH_INSTANCE_BINDING),
        ];
        let vertex_attributes = [
            vk::VertexInputAttributeDescription::default()
                .location(0)
                .binding(0)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, position) as u32),
            vk::VertexInputAttributeDescription::default()
                .location(1)
                .binding(0)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, normal) as u32),
            vk::VertexInputAttributeDescription::default()
                .location(2)
                .binding(0)
                .format(vk::Format::R32G32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, uv) as u32),
            vk::VertexInputAttributeDescription::default()
                .location(3)
                .binding(0)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, color) as u32),
            vk::VertexInputAttributeDescription::default()
                .location(4)
                .binding(1)
                .format(vk::Format::R32G32B32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, position) as u32),
            // Tangent — location 16, 17-й входной атрибут: нужен maxVertexInputAttributes ≥ 17.
            vk::VertexInputAttributeDescription::default()
                .location(16)
                .binding(0)
                .format(vk::Format::R32G32B32A32_SFLOAT)
                .offset(std::mem::offset_of!(Vertex, tangent) as u32),
        ]
        .into_iter()
        .chain(instance_attributes(
            MESH_INSTANCE_BINDING,
            5,
            MESH_INSTANCE_VECTORS,
        ))
        .collect::<Vec<_>>();
        let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(&vertex_bindings)
            .vertex_attribute_descriptions(&vertex_attributes);
        let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport_state = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
            .polygon_mode(vk::PolygonMode::FILL)
            .cull_mode(vk::CullModeFlags::BACK)
            .front_face(vk::FrontFace::COUNTER_CLOCKWISE)
            .line_width(1.0);
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(vk::SampleCountFlags::TYPE_1);
        let velocity_write = vk::PipelineColorBlendAttachmentState::default()
            .color_write_mask(vk::ColorComponentFlags::R | vk::ColorComponentFlags::G);
        let opaque_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .color_write_mask(vk::ColorComponentFlags::RGBA),
            velocity_write,
        ];
        let blend_attachments = [
            vk::PipelineColorBlendAttachmentState::default()
                .blend_enable(true)
                .src_color_blend_factor(vk::BlendFactor::SRC_ALPHA)
                .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
                .color_blend_op(vk::BlendOp::ADD)
                .color_write_mask(
                    vk::ColorComponentFlags::R
                        | vk::ColorComponentFlags::G
                        | vk::ColorComponentFlags::B,
                ),
            velocity_write,
        ];
        let opaque_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&opaque_attachments);
        let transparent_blend =
            vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
        let opaque_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS);
        let equal_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(true)
            .depth_compare_op(vk::CompareOp::LESS_OR_EQUAL);
        let blend_depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_test_enable(true)
            .depth_write_enable(false)
            .depth_compare_op(vk::CompareOp::LESS);
        let dynamic_states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::CULL_MODE,
            vk::DynamicState::FRONT_FACE,
        ];
        let dynamic_state =
            vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
        let color_formats = [OFFSCREEN_FORMAT, VELOCITY_FORMAT];
        let mut opaque_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut equal_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut mask_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let mut blend_rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&color_formats)
            .depth_attachment_format(DEPTH_FORMAT);
        let create_info = [
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&opaque_depth)
                .color_blend_state(&opaque_blend)
                .dynamic_state(&dynamic_state)
                .layout(layout)
                .push_next(&mut opaque_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&opaque_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&equal_depth)
                .color_blend_state(&opaque_blend)
                .dynamic_state(&dynamic_state)
                .layout(layout)
                .push_next(&mut equal_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&mask_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&opaque_depth)
                .color_blend_state(&opaque_blend)
                .dynamic_state(&dynamic_state)
                .layout(layout)
                .push_next(&mut mask_rendering),
            vk::GraphicsPipelineCreateInfo::default()
                .stages(&blend_stages)
                .vertex_input_state(&vertex_input)
                .input_assembly_state(&input_assembly)
                .viewport_state(&viewport_state)
                .rasterization_state(&rasterization)
                .multisample_state(&multisample)
                .depth_stencil_state(&blend_depth)
                .color_blend_state(&transparent_blend)
                .dynamic_state(&dynamic_state)
                .layout(layout)
                .push_next(&mut blend_rendering),
        ];
        if mrt {
            let v = ssr::variants(device, self.pipeline_cache()?, &create_info[..3])?;
            return Ok(SurfacePipelines {
                opaque: v[0],
                opaque_equal: v[1],
                mask: v[2],
                blend: vk::Pipeline::null(),
            });
        }
        // SAFETY: these pipelines reuse the validated mesh vertex interface and active render formats.
        let mut pipelines = match unsafe {
            device.create_graphics_pipelines(self.pipeline_cache()?, &create_info, None)
        } {
            Ok(pipelines) => pipelines,
            Err((pipelines, error)) => {
                for pipeline in pipelines {
                    unsafe { device.destroy_pipeline(pipeline, None) };
                }
                return Err(RenderError::Vulkan(error));
            }
        };
        if pipelines.len() != 4 {
            for pipeline in pipelines {
                unsafe { device.destroy_pipeline(pipeline, None) };
            }
            return Err(RenderError::InvalidState(
                "surface shader pipelines не созданы полностью",
            ));
        }
        Ok(SurfacePipelines {
            opaque: pipelines.remove(0),
            opaque_equal: pipelines.remove(0),
            mask: pipelines.remove(0),
            blend: pipelines.remove(0),
        })
    }

    pub(crate) fn create_skybox_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let cache = self.pipeline_cache()?;
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        self.skybox_pipeline = Some(create_skybox_graphics_pipeline(&device, cache, layout)?);
        Ok(())
    }

    /// Pipeline для depth-only shadow pass с фиксированным depth bias.
    pub(crate) fn create_shadow_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let cache = self.pipeline_cache()?;
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        self.shadow_pipeline = Some(create_shadow_graphics_pipeline(
            &device,
            cache,
            layout,
            SHADOW_VERTEX_SHADER,
            false,
            self.bindless.is_some(),
        )?);
        Ok(())
    }

    pub(crate) fn create_local_shadow_pipeline(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let cache = self.pipeline_cache()?;
        let layout = self
            .pipeline_layout
            .ok_or(RenderError::InvalidState("pipeline layout отсутствует"))?;
        self.local_shadow_pipeline = Some(create_shadow_graphics_pipeline(
            &device,
            cache,
            layout,
            LOCAL_SHADOW_VERTEX_SHADER,
            false,
            self.bindless.is_some(),
        )?);
        Ok(())
    }
}
