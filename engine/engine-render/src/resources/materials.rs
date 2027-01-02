//! GPU-материалы, surface-шейдеры и их uniform-данные.

use crate::*;

pub(crate) const USER_MATERIAL_WITH_UV_SIZE: usize =
    USER_MATERIAL_UNIFORMS_SIZE + 2 * size_of::<[f32; 4]>();

impl Renderer {
    /// Текстуры карт Lit и пользовательских слотов с учётом fallback.
    #[allow(clippy::type_complexity)]
    fn material_textures(
        &self,
        material: &Material,
    ) -> Result<([Arc<Texture>; 7], [Arc<Texture>; 8]), RenderError> {
        let shader_properties = material
            .shader
            .and_then(|shader| self.surface_shaders.get(shader.0))
            .and_then(Option::as_ref)
            .map_or(&[][..], |shader| shader.properties.as_slice());
        let texture_for = |texture: Option<TextureId>, fallback: usize| {
            self.textures
                .get(texture.map_or(fallback, |texture| texture.0))
                .and_then(Option::as_ref)
                .cloned()
                .ok_or(RenderError::InvalidState("material texture отсутствует"))
        };
        let texture_refs = [
            texture_for(material.base_color_texture, WHITE_SRGB_TEXTURE)?,
            texture_for(material.metallic_roughness_texture, WHITE_LINEAR_TEXTURE)?,
            texture_for(material.normal_texture, FLAT_NORMAL_TEXTURE)?,
            texture_for(material.emissive_texture, WHITE_SRGB_TEXTURE)?,
            texture_for(material.occlusion_texture, WHITE_LINEAR_TEXTURE)?,
            texture_for(material.roughness_texture, WHITE_LINEAR_TEXTURE)?,
            texture_for(material.metallic_texture, WHITE_LINEAR_TEXTURE)?,
        ];
        let user_texture_refs: [Arc<Texture>; 8] = (0..8)
            .map(|slot| {
                // Binding 15 is shared, never aliased within a shader: Lit reads height,
                // custom surfaces keep their eighth texture. No new descriptor limit.
                if material.shader.is_none() && slot == 7 {
                    return texture_for(material.height_texture, WHITE_LINEAR_TEXTURE);
                }
                let property = shader_properties.iter().find(|property| {
                    property.kind == SurfacePropertyKind::Texture && property.slot == slot
                });
                let fallback = match property.map(|property| property.fallback) {
                    Some(SurfaceTextureFallback::Black) => BLACK_TEXTURE,
                    Some(SurfaceTextureFallback::Normal) => FLAT_NORMAL_TEXTURE,
                    Some(SurfaceTextureFallback::White) => property
                        .and_then(|property| property.color_space)
                        .map_or(WHITE_LINEAR_TEXTURE, |space| match space {
                            TextureColorSpace::Srgb => WHITE_SRGB_TEXTURE,
                            TextureColorSpace::Linear => WHITE_LINEAR_TEXTURE,
                        }),
                    None => WHITE_LINEAR_TEXTURE,
                };
                self.textures
                    .get(material.user_textures[slot].map_or(fallback, |texture| texture.0))
                    .and_then(Option::as_ref)
                    .cloned()
                    .ok_or(RenderError::InvalidState(
                        "user material texture отсутствует",
                    ))
            })
            .collect::<Result<Vec<_>, _>>()?
            .try_into()
            .map_err(|_| RenderError::InvalidState("неверное число user textures"))?;
        Ok((texture_refs, user_texture_refs))
    }

    pub(crate) fn upload_material(&self, material: &Material) -> Result<GpuMaterial, RenderError> {
        let (textures, user_textures) = self.material_textures(material)?;
        let binding = match &self.bindless {
            Some(bindless) => {
                let mut indices = [0; RECORD_TEXTURES];
                for (index, texture) in indices
                    .iter_mut()
                    .zip(textures.iter().chain(&user_textures))
                {
                    *index = texture
                        .slot
                        .as_ref()
                        .ok_or(RenderError::InvalidState("текстура вне bindless-таблицы"))?
                        .index();
                }
                MaterialBinding::Bindless {
                    set: bindless.set,
                    slot: bindless.create_material(&material_record_bytes(
                        material,
                        indices,
                        textures[2].reconstruct_z,
                    ))?,
                }
            }
            None => self.create_material_set(material, &textures, &user_textures)?,
        };
        Ok(GpuMaterial {
            binding,
            double_sided: material.double_sided,
            _textures: textures,
            _user_textures: user_textures,
            alpha_mode: material.alpha_mode,
            shader: material.shader,
            tree: material.tree.is_some(),
            wetness: material.wetness,
            ripple_strength: material.ripple_strength,
        })
    }

    /// Обычный путь: собственные uniform-буферы и набор дескрипторов материала.
    fn create_material_set(
        &self,
        material: &Material,
        texture_refs: &[Arc<Texture>; 7],
        user_texture_refs: &[Arc<Texture>; 8],
    ) -> Result<MaterialBinding, RenderError> {
        let device = self.device()?;
        let uniform_buffer = HostBuffer::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
            &lit_uniform_bytes(material, texture_refs[2].reconstruct_z),
        )?;
        let user_uniform_buffer = match &self.builtin_user_uniform {
            Some(shared) if uses_shared_user_uniform(material) => Arc::clone(shared),
            _ => Arc::new(HostBuffer::new(
                self.instance()?,
                device,
                self.physical_device,
                vk::BufferUsageFlags::UNIFORM_BUFFER,
                &user_material_uniform_bytes(material),
            )?),
        };
        let pool_sizes = [
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::UNIFORM_BUFFER)
                .descriptor_count(2),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLED_IMAGE)
                .descriptor_count(15),
            vk::DescriptorPoolSize::default()
                .ty(vk::DescriptorType::SAMPLER)
                .descriptor_count(1),
        ];
        let pool_info = vk::DescriptorPoolCreateInfo::default()
            .max_sets(1)
            .pool_sizes(&pool_sizes);
        // The pool holds two material uniforms, fifteen images and one sampler.
        let pool = OwnedDescriptorPool::new(device, &pool_info)?;
        let layouts = [self.material_set_layout()?];
        let allocate_info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool.handle)
            .set_layouts(&layouts);
        // SAFETY: the pool was sized for one material set of this layout.
        let set = unsafe { device.allocate_descriptor_sets(&allocate_info) }?
            .into_iter()
            .next()
            .ok_or(RenderError::InvalidState(
                "не создан material descriptor set",
            ))?;

        let image_infos: [vk::DescriptorImageInfo; 7] = std::array::from_fn(|index| {
            vk::DescriptorImageInfo::default()
                .image_view(texture_refs[index].image.view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        });
        let user_image_infos: [vk::DescriptorImageInfo; 8] = std::array::from_fn(|index| {
            vk::DescriptorImageInfo::default()
                .image_view(user_texture_refs[index].image.view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        });
        let sampler = self
            .sampler
            .ok_or(RenderError::InvalidState("sampler отсутствует"))?;
        let sampler_info = [vk::DescriptorImageInfo::default().sampler(sampler)];
        let buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(uniform_buffer.buffer)
            .offset(0)
            .range(MATERIAL_UNIFORMS_SIZE as vk::DeviceSize)];
        let user_buffer_info = [vk::DescriptorBufferInfo::default()
            .buffer(user_uniform_buffer.buffer)
            .offset(0)
            .range(USER_MATERIAL_WITH_UV_SIZE as vk::DeviceSize)];
        let mut writes = vec![
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(0)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&buffer_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(7)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                .buffer_info(&user_buffer_info),
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(6)
                .descriptor_type(vk::DescriptorType::SAMPLER)
                .image_info(&sampler_info),
        ];
        for index in 0..5 {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(index as u32 + 1)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&image_infos[index..index + 1]),
            );
        }
        for (index, binding) in [(5, 16), (6, 17)] {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(binding)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&image_infos[index..index + 1]),
            );
        }
        for index in 0..8 {
            writes.push(
                vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(index as u32 + 8)
                    .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                    .image_info(&user_image_infos[index..index + 1]),
            );
        }
        // SAFETY: the material keeps every image alive until its descriptor pool drops.
        unsafe { device.update_descriptor_sets(&writes, &[]) };
        Ok(MaterialBinding::Own {
            _pool: Box::new(pool),
            set,
            _uniform_buffer: Box::new(uniform_buffer),
            _user_uniform_buffer: user_uniform_buffer,
        })
    }
}

/// Uniform-буфер освещения и его набор дескрипторов для одного слота кадра.
pub(crate) struct FrameUniforms {
    pub(crate) buffer: HostBuffer,
    pub(crate) set: vk::DescriptorSet,
    pub(crate) local_lights: GrowingBuffer,
    pub(crate) local_shadow_matrices: HostBuffer,
    pub(crate) _cluster_buffer: HostBuffer,
    pub(crate) cluster_bounds: HostBuffer,
}

/// Текстура в device-local памяти; материал выбирает её цветовое пространство.
pub(crate) struct Texture {
    pub(crate) reconstruct_z: bool,
    pub(crate) image: DeviceImage,
    pub(crate) color_space: TextureColorSpace,
    pub(crate) extent: vk::Extent2D,
    /// Изображение создано с `TRANSFER_SRC`: его можно копировать в слой проектора.
    pub(crate) transfer_src: bool,
    pub(crate) upload_serial: u64,
    /// Место в таблице bindless-пути.
    pub(crate) slot: Option<BindlessSlot>,
}

/// Set 1 материала.
pub(crate) enum MaterialBinding {
    // Пул уничтожается раньше буферов, на которые ссылается его набор.
    Own {
        _pool: Box<OwnedDescriptorPool>,
        set: vk::DescriptorSet,
        _uniform_buffer: Box<HostBuffer>,
        _user_uniform_buffer: Arc<HostBuffer>,
    },
    /// Набор общий для всех материалов, запись выбирает `slot`.
    Bindless {
        set: vk::DescriptorSet,
        slot: BindlessSlot,
    },
}

/// Материал владеет своей привязкой и держит текстуры, на которые она ссылается.
pub(crate) struct GpuMaterial {
    pub(crate) binding: MaterialBinding,
    pub(crate) double_sided: bool,
    pub(crate) _textures: [Arc<Texture>; 7],
    pub(crate) _user_textures: [Arc<Texture>; 8],
    pub(crate) alpha_mode: AlphaMode,
    pub(crate) shader: Option<ShaderId>,
    pub(crate) tree: bool,
    pub(crate) wetness: f32,
    pub(crate) ripple_strength: f32,
}

impl GpuMaterial {
    pub(crate) fn set(&self) -> vk::DescriptorSet {
        match &self.binding {
            MaterialBinding::Own { set, .. } | MaterialBinding::Bindless { set, .. } => *set,
        }
    }

    /// Номер записи в общей таблице; обычный путь его не читает.
    pub(crate) fn index(&self) -> u32 {
        match &self.binding {
            MaterialBinding::Own { .. } => 0,
            MaterialBinding::Bindless { slot, .. } => slot.index(),
        }
    }
}

pub(crate) struct GpuSurfaceShader {
    pub(crate) retired_decals: Vec<vk::Pipeline>,
    pub(crate) source: SurfaceShaderSource,
    pub(crate) ssr: Option<SurfacePipelines>,
    pub(crate) device: ash::Device,
    pub(crate) pipelines: SurfacePipelines,
    pub(crate) properties: Vec<SurfaceProperty>,
    pub(crate) references: usize,
}

#[derive(Clone, Copy)]
pub(crate) struct SurfacePipelines {
    pub(crate) opaque: vk::Pipeline,
    pub(crate) opaque_equal: vk::Pipeline,
    pub(crate) mask: vk::Pipeline,
    pub(crate) blend: vk::Pipeline,
}

impl Drop for GpuSurfaceShader {
    fn drop(&mut self) {
        for &pipeline in &self.retired_decals {
            // SAFETY: retired with the owner after all submitted views finish.
            unsafe { self.device.destroy_pipeline(pipeline, None) };
        }
        if let Some(p) = self.ssr {
            for pipeline in [p.opaque, p.opaque_equal, p.mask] {
                // SAFETY: retired together with this material's standard pipelines.
                unsafe { self.device.destroy_pipeline(pipeline, None) };
            }
        }
        for pipeline in [
            self.pipelines.opaque,
            self.pipelines.opaque_equal,
            self.pipelines.mask,
            self.pipelines.blend,
        ] {
            if pipeline != vk::Pipeline::null() {
                // SAFETY: a surface shader is dropped only after its frame uses are retired.
                unsafe { self.device.destroy_pipeline(pipeline, None) };
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn material_uniform_bytes(material: &Material) -> [u8; MATERIAL_UNIFORMS_SIZE] {
    lit_uniform_bytes(material, false)
}
pub(crate) fn lit_uniform_bytes(
    material: &Material,
    reconstruct_z: bool,
) -> [u8; MATERIAL_UNIFORMS_SIZE] {
    let (alpha_cutoff, alpha_mode) = match material.alpha_mode {
        AlphaMode::Opaque => (0.0, 0.0),
        AlphaMode::Mask { cutoff } => (cutoff, 1.0),
        AlphaMode::Blend => (0.0, 2.0),
    };
    let tree = material.tree.unwrap_or_default();
    float_bytes(&[
        material.base_color[0],
        material.base_color[1],
        material.base_color[2],
        // Existing padding, shared by the regular and alpha-mask shadow passes.
        if material.shader.is_none() {
            material.texture_scales[0]
        } else {
            1.0
        },
        material.metallic,
        material.roughness,
        material.normal_scale,
        if reconstruct_z {
            2.0
        } else if material.normal_texture.is_some() {
            1.0
        } else {
            0.0
        },
        material.emissive[0],
        material.emissive[1],
        material.emissive[2],
        // Previously padding; preserve the existing uniform and shadow-pass layout.
        if material.shader.is_none() && material.height_texture.is_some() {
            material.height_scale
        } else {
            0.0
        },
        material.opacity,
        alpha_cutoff,
        alpha_mode,
        material.occlusion_strength,
        // A bound fallback is not an authored map. This is independent of optical POM scale.
        if material.shader.is_none() {
            material.wetness.clamp(0.0, 1.0)
        } else {
            0.0
        },
        if material.shader.is_none() && material.height_texture.is_some() {
            1.0
        } else {
            0.0
        },
        if material.shader.is_none() {
            material.ripple_strength.clamp(0.0, 1.0)
        } else {
            0.0
        },
        0.0,
        f32::from(tree.leaves),
        f32::from(tree.pixelated),
        tree.translucency,
        0.0,
    ])
}

/// Built-in materials with default user data can share the default GPU uniform buffer.
pub(crate) fn uses_shared_user_uniform(material: &Material) -> bool {
    material.shader.is_none()
        && material.user_values == [[0.0; 4]; 16]
        && material.texture_scales == [1.0; 8]
}

pub(crate) fn user_material_uniform_bytes(material: &Material) -> [u8; USER_MATERIAL_WITH_UV_SIZE] {
    let mut bytes = [0; USER_MATERIAL_WITH_UV_SIZE];
    for (index, value) in material
        .user_values
        .iter()
        .flatten()
        .chain(&material.texture_scales)
        .enumerate()
    {
        bytes[index * size_of::<f32>()..(index + 1) * size_of::<f32>()]
            .copy_from_slice(&value.to_ne_bytes());
    }
    bytes
}

pub(crate) fn spirv_bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}
