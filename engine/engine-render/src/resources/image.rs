//! Изображения устройства, mip-уровни, барьеры текстур и сэмплеры.

use crate::*;

/// View LUT для composite: `None` — встроенная identity LUT (индекс 0).
pub(crate) fn color_lut_view(
    luts: &[Option<DeviceImage>],
    lut: Option<ColorLutId>,
) -> Option<vk::ImageView> {
    luts.get(lut.map_or(0, |lut| lut.0))
        .and_then(Option::as_ref)
        .map(|image| image.view)
}

/// Форма изображения `DeviceImage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ImageShape {
    /// 2D-изображение или 2D-массив.
    Flat,
    /// 2D-массив, включая массив из одного слоя.
    Array,
    /// Cube-совместимое изображение из шести слоёв.
    Cube,
    /// 3D-изображение заданной глубины.
    Volume(u32),
}

pub(crate) struct DeviceImage {
    pub(crate) allocation_bytes: u64,
    pub(crate) device: ash::Device,
    pub(crate) image: vk::Image,
    pub(crate) memory: vk::DeviceMemory,
    pub(crate) view: vk::ImageView,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) format: vk::Format,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) subresource_range: vk::ImageSubresourceRange,
    pub(crate) layer_views: Vec<vk::ImageView>,
    pub(crate) mip_array_views: Vec<vk::ImageView>,
}

impl DeviceImage {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers(
            instance,
            device,
            physical_device,
            extent,
            format,
            usage,
            subresource_range,
            1,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_array(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
        array_layers: u32,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers(
            instance,
            device,
            physical_device,
            extent,
            format,
            usage,
            subresource_range,
            array_layers,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_array_without_layer_views(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
        array_layers: u32,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers_kind_views(
            instance,
            device,
            physical_device,
            extent,
            format,
            usage,
            subresource_range,
            array_layers,
            ImageShape::Array,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_layers(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
        array_layers: u32,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers_kind(
            instance,
            device,
            physical_device,
            extent,
            format,
            usage,
            subresource_range,
            array_layers,
            ImageShape::Flat,
        )
    }

    /// 3D-изображение `size³` с одним mip-уровнем (LUT цветокоррекции).
    pub(crate) fn new_3d(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        size: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers_kind(
            instance,
            device,
            physical_device,
            vk::Extent2D {
                width: size,
                height: size,
            },
            format,
            usage,
            color_mip_subresource_range(0, 1),
            1,
            ImageShape::Volume(size),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_cube(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        size: u32,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        mip_levels: u32,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers_kind(
            instance,
            device,
            physical_device,
            vk::Extent2D {
                width: size,
                height: size,
            },
            format,
            usage,
            color_mip_subresource_range(0, mip_levels),
            6,
            ImageShape::Cube,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_layers_kind(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
        array_layers: u32,
        shape: ImageShape,
    ) -> Result<Self, RenderError> {
        Self::new_with_layers_kind_views(
            instance,
            device,
            physical_device,
            extent,
            format,
            usage,
            subresource_range,
            array_layers,
            shape,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_with_layers_kind_views(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
        format: vk::Format,
        usage: vk::ImageUsageFlags,
        subresource_range: vk::ImageSubresourceRange,
        array_layers: u32,
        shape: ImageShape,
        create_layer_views: bool,
    ) -> Result<Self, RenderError> {
        let cube_compatible = shape == ImageShape::Cube;
        let depth = match shape {
            ImageShape::Volume(depth) => depth,
            ImageShape::Flat | ImageShape::Array | ImageShape::Cube => 1,
        };
        if array_layers == 0 {
            return Err(RenderError::InvalidConfig(
                "image должен иметь хотя бы один слой",
            ));
        }
        let mut subresource_range = subresource_range;
        subresource_range.layer_count = array_layers;
        let image_info = vk::ImageCreateInfo::default()
            .flags(if cube_compatible {
                vk::ImageCreateFlags::CUBE_COMPATIBLE
            } else {
                vk::ImageCreateFlags::empty()
            })
            .image_type(if depth > 1 {
                vk::ImageType::TYPE_3D
            } else {
                vk::ImageType::TYPE_2D
            })
            .format(format)
            .extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth,
            })
            .mip_levels(subresource_range.level_count)
            .array_layers(array_layers)
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL)
            .usage(usage)
            .sharing_mode(vk::SharingMode::EXCLUSIVE)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        // SAFETY: image parameters use a supported optimal format and non-zero extent.
        let image = unsafe { device.create_image(&image_info, None) }?;
        let mut target = Self {
            allocation_bytes: 0,
            device: device.clone(),
            image,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            #[cfg(all(windows, feature = "dlss"))]
            format,
            #[cfg(all(windows, feature = "dlss"))]
            subresource_range,
            layer_views: Vec::new(),
            mip_array_views: Vec::new(),
        };
        // SAFETY: image was created by this device and remains alive.
        let requirements = unsafe { device.get_image_memory_requirements(target.image) };
        target.allocation_bytes = requirements.size;
        let memory_type = find_memory_type(
            instance,
            physical_device,
            requirements.memory_type_bits,
            vk::MemoryPropertyFlags::DEVICE_LOCAL,
        )
        .ok_or_else(|| {
            RenderError::Unsupported("нет DEVICE_LOCAL memory для offscreen image".to_owned())
        })?;
        let allocate_info = vk::MemoryAllocateInfo::default()
            .allocation_size(requirements.size)
            .memory_type_index(memory_type);
        // SAFETY: allocation requirements and memory type were reported for this image/device.
        target.memory = unsafe { device.allocate_memory(&allocate_info, None) }?;
        // SAFETY: memory allocation satisfies the image's reported requirements.
        unsafe { device.bind_image_memory(target.image, target.memory, 0) }?;
        let view_info = vk::ImageViewCreateInfo::default()
            .image(target.image)
            .view_type(image_view_type(shape, array_layers))
            .format(format)
            .components(vk::ComponentMapping::default())
            .subresource_range(subresource_range);
        // SAFETY: image view range matches the image's concrete mip and array-layer counts.
        target.view = unsafe { device.create_image_view(&view_info, None) }?;
        if create_layer_views && array_layers > 1 {
            for layer in 0..array_layers {
                let layer_view_info = vk::ImageViewCreateInfo::default()
                    .image(target.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(format)
                    .components(vk::ComponentMapping::default())
                    .subresource_range(subresource_range.base_array_layer(layer).layer_count(1));
                // SAFETY: the per-layer view addresses one valid layer of the array image.
                target
                    .layer_views
                    .push(unsafe { device.create_image_view(&layer_view_info, None) }?);
            }
        }
        if cube_compatible {
            for mip_level in 0..subresource_range.level_count {
                let mip_view_info = vk::ImageViewCreateInfo::default()
                    .image(target.image)
                    .view_type(vk::ImageViewType::TYPE_2D_ARRAY)
                    .format(format)
                    .components(vk::ComponentMapping::default())
                    .subresource_range(
                        color_mip_subresource_range(mip_level, 1).layer_count(array_layers),
                    );
                // SAFETY: each storage view addresses one mip and all six cube-compatible layers.
                target
                    .mip_array_views
                    .push(unsafe { device.create_image_view(&mip_view_info, None) }?);
            }
        }
        Ok(target)
    }
}

fn image_view_type(shape: ImageShape, array_layers: u32) -> vk::ImageViewType {
    match shape {
        ImageShape::Cube => vk::ImageViewType::CUBE,
        ImageShape::Volume(_) => vk::ImageViewType::TYPE_3D,
        ImageShape::Array => vk::ImageViewType::TYPE_2D_ARRAY,
        ImageShape::Flat if array_layers == 1 => vk::ImageViewType::TYPE_2D,
        ImageShape::Flat => vk::ImageViewType::TYPE_2D_ARRAY,
    }
}

impl Drop for DeviceImage {
    fn drop(&mut self) {
        for view in self.mip_array_views.drain(..) {
            // SAFETY: each mip view is an owned child and is destroyed before its image.
            unsafe { self.device.destroy_image_view(view, None) };
        }
        for view in self.layer_views.drain(..) {
            // SAFETY: each layer view is an owned child of the image and is destroyed first.
            unsafe { self.device.destroy_image_view(view, None) };
        }
        if self.view != vk::ImageView::null() {
            // SAFETY: view is an owned child of image and is destroyed before its image.
            unsafe { self.device.destroy_image_view(self.view, None) };
        }
        if self.image != vk::Image::null() {
            // SAFETY: image is no longer used by the queue and its view was destroyed first.
            unsafe { self.device.destroy_image(self.image, None) };
        }
        if self.memory != vk::DeviceMemory::null() {
            // SAFETY: image is destroyed before freeing its bound memory.
            unsafe { self.device.free_memory(self.memory, None) };
        }
    }
}

pub(crate) fn mip_level_count(width: u32, height: u32) -> u32 {
    32 - width.max(height).leading_zeros()
}

pub(crate) fn mip_extent(width: u32, height: u32, mip_level: u32) -> vk::Extent2D {
    vk::Extent2D {
        width: (width >> mip_level).max(1),
        height: (height >> mip_level).max(1),
    }
}

pub(crate) fn texture_mip_blit_region(
    source_mip_level: u32,
    source_extent: vk::Extent2D,
    destination_extent: vk::Extent2D,
) -> vk::ImageBlit {
    vk::ImageBlit::default()
        .src_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .mip_level(source_mip_level)
                .base_array_layer(0)
                .layer_count(1),
        )
        .src_offsets([
            vk::Offset3D::default(),
            vk::Offset3D {
                x: source_extent.width as i32,
                y: source_extent.height as i32,
                z: 1,
            },
        ])
        .dst_subresource(
            vk::ImageSubresourceLayers::default()
                .aspect_mask(vk::ImageAspectFlags::COLOR)
                .mip_level(source_mip_level + 1)
                .base_array_layer(0)
                .layer_count(1),
        )
        .dst_offsets([
            vk::Offset3D::default(),
            vk::Offset3D {
                x: destination_extent.width as i32,
                y: destination_extent.height as i32,
                z: 1,
            },
        ])
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn texture_image_barrier(
    image: vk::Image,
    subresource_range: vk::ImageSubresourceRange,
    old_layout: vk::ImageLayout,
    new_layout: vk::ImageLayout,
    src_stage_mask: vk::PipelineStageFlags2,
    src_access_mask: vk::AccessFlags2,
    dst_stage_mask: vk::PipelineStageFlags2,
    dst_access_mask: vk::AccessFlags2,
) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(src_stage_mask)
        .src_access_mask(src_access_mask)
        .dst_stage_mask(dst_stage_mask)
        .dst_access_mask(dst_access_mask)
        .old_layout(old_layout)
        .new_layout(new_layout)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(subresource_range)
}

pub(crate) fn texture_upload_barrier(
    image: vk::Image,
    mip_levels: u32,
) -> vk::ImageMemoryBarrier2<'static> {
    texture_image_barrier(
        image,
        color_mip_subresource_range(0, mip_levels),
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::PipelineStageFlags2::NONE,
        vk::AccessFlags2::NONE,
        vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
        vk::AccessFlags2::TRANSFER_WRITE,
    )
}

pub(crate) fn texture_mip_source_barrier(
    image: vk::Image,
    subresource_range: vk::ImageSubresourceRange,
) -> vk::ImageMemoryBarrier2<'static> {
    texture_image_barrier(
        image,
        subresource_range,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::PipelineStageFlags2::BLIT,
        vk::AccessFlags2::TRANSFER_READ,
    )
}

pub(crate) fn texture_mip_shader_barrier(
    image: vk::Image,
    subresource_range: vk::ImageSubresourceRange,
) -> vk::ImageMemoryBarrier2<'static> {
    texture_image_barrier(
        image,
        subresource_range,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::PipelineStageFlags2::BLIT,
        vk::AccessFlags2::TRANSFER_READ,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
    )
}

pub(crate) fn texture_mip_destination_shader_barrier(
    image: vk::Image,
    subresource_range: vk::ImageSubresourceRange,
) -> vk::ImageMemoryBarrier2<'static> {
    texture_image_barrier(
        image,
        subresource_range,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT,
        vk::AccessFlags2::TRANSFER_WRITE,
        vk::PipelineStageFlags2::FRAGMENT_SHADER,
        vk::AccessFlags2::SHADER_SAMPLED_READ,
    )
}

/// Плотная раскладка RGBA8 mip-цепочки: `(уровень, смещение от начала цепочки, размер)`.
pub(crate) fn mip_chain_layout(
    width: u32,
    height: u32,
    mip_levels: u32,
) -> Vec<(u32, usize, vk::Extent2D)> {
    let mut offset = 0;
    (0..mip_levels)
        .map(|level| {
            let extent = mip_extent(width, height, level);
            let entry = (level, offset, extent);
            offset += extent.width as usize * extent.height as usize * 4;
            entry
        })
        .collect()
}

/// Сумма по области texel-ов уровня 0: `[R, G, B, A, масса]`. RGB — взвешенная сумма `2c - 255`,
/// alpha — взвешенная сумма `a`. `f32` вдвое уже `f64`: суммы уровня 1 для 4096² занимают 80 МиБ.
/// Для степеней двойки веса точные, суммы целые; выше 2^24 возможны отличия в последнем знаке.
type MipSum = [f32; 5];

/// Строит RGBA8 mip-цепочку normal map. Уровень 0 копируется без изменений; уровни `n >= 1`
/// содержат нормализованное среднее векторов области уровня 0 (через цепочку взвешенных сумм),
/// alpha — линейное среднее с теми же весами. Крупные буферы резервируются через
/// `try_reserve_exact`: при нехватке памяти возвращается `InvalidTexture`, а не паника.
pub(crate) fn normal_mip_chain(
    width: u32,
    height: u32,
    rgba: &[u8],
) -> Result<Vec<u8>, RenderError> {
    let mip_levels = mip_level_count(width, height);
    let layout = mip_chain_layout(width, height, mip_levels);
    let total = layout.last().map_or(0, |(_, offset, extent)| {
        offset + extent.width as usize * extent.height as usize * 4
    });
    let mut chain = Vec::new();
    chain
        .try_reserve_exact(total)
        .map_err(|_| normal_mip_allocation_error(total))?;
    chain.resize(total, 0);
    chain[..rgba.len()].copy_from_slice(rgba);
    let mut sums: Vec<MipSum> = Vec::new();
    for level in 1..mip_levels {
        let source = mip_extent(width, height, level - 1);
        let destination = mip_extent(width, height, level);
        let sample = |index: usize| -> MipSum {
            if level == 1 {
                let texel = &rgba[index * 4..index * 4 + 4];
                [
                    f32::from(2 * i16::from(texel[0]) - 255),
                    f32::from(2 * i16::from(texel[1]) - 255),
                    f32::from(2 * i16::from(texel[2]) - 255),
                    f32::from(texel[3]),
                    1.0,
                ]
            } else {
                sums[index]
            }
        };
        sums = box_sums(source, destination, sample)?;
        let (_, offset, _) = layout[level as usize];
        encode_normal_level(&sums, &mut chain[offset..]);
    }
    Ok(chain)
}

fn normal_mip_allocation_error(bytes: usize) -> RenderError {
    RenderError::InvalidTexture(format!(
        "не хватает памяти для mip-цепочки normal map: {bytes} байт"
    ))
}

/// Весовые ячейки источника для каждого texel-а приёмника по одной оси, в целых единицах
/// `dst` (без ошибок округления): доля `[d*src/dst, (d+1)*src/dst)` в ячейке `s`.
fn box_axis_weights(source: u32, destination: u32) -> Vec<Vec<(usize, f32)>> {
    let (source, destination) = (u64::from(source), u64::from(destination));
    (0..destination)
        .map(|index| {
            let start = index * source;
            let end = (index + 1) * source;
            (start / destination..end.div_ceil(destination))
                .filter_map(|cell| {
                    let cell_start = cell * destination;
                    let cell_end = cell_start + destination;
                    let overlap = end.min(cell_end).saturating_sub(start.max(cell_start));
                    (overlap > 0)
                        .then_some((cell as usize, (overlap as f64 / destination as f64) as f32))
                })
                .collect()
        })
        .collect()
}

/// Двумерный box-фильтр сумм: каждый texel приёмника — взвешенная сумма texel-ов источника.
fn box_sums(
    source: vk::Extent2D,
    destination: vk::Extent2D,
    sample: impl Fn(usize) -> MipSum,
) -> Result<Vec<MipSum>, RenderError> {
    let columns = box_axis_weights(source.width, destination.width);
    let rows = box_axis_weights(source.height, destination.height);
    let count = destination.width as usize * destination.height as usize;
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| normal_mip_allocation_error(count * std::mem::size_of::<MipSum>()))?;
    for row in &rows {
        for column in &columns {
            let mut sum = [0.0; 5];
            for &(y, wy) in row {
                for &(x, wx) in column {
                    let texel = sample(y * source.width as usize + x);
                    for (total, value) in sum.iter_mut().zip(texel) {
                        *total += value * wx * wy;
                    }
                }
            }
            out.push(sum);
        }
    }
    Ok(out)
}

/// Кодирует нормализованные векторы и alpha-среднее одного уровня в RGBA8. Нормализация — одно
/// деление на длину; вычисление идёт в `f64`, как и прежде, поэтому кодирование не меняется.
fn encode_normal_level(sums: &[MipSum], out: &mut [u8]) {
    for (index, sum) in sums.iter().enumerate() {
        let [x, y, z] = [f64::from(sum[0]), f64::from(sum[1]), f64::from(sum[2])];
        let mass = f64::from(sum[4]);
        let length = (x * x + y * y + z * z).sqrt();
        let vector = if length > NORMAL_ZERO_RELATIVE * 255.0 * mass {
            let inv = 1.0 / length;
            [x * inv, y * inv, z * inv]
        } else {
            [0.0, 0.0, 1.0]
        };
        let texel = &mut out[index * 4..index * 4 + 4];
        for (byte, component) in texel.iter_mut().zip(vector) {
            *byte = ((component * 0.5 + 0.5) * 255.0).round().clamp(0.0, 255.0) as u8;
        }
        texel[3] = (f64::from(sum[3]) / mass).round().clamp(0.0, 255.0) as u8;
    }
}

/// Относительный порог нулевой суммы: `|Σ| ≤ NORMAL_ZERO_RELATIVE · 255 · масса` даёт fallback
/// `(0, 0, 1)`. Порог относительный, потому что ошибка `f32` растёт вместе с величиной суммы:
/// абсолютный порог не различает шум округления при массе 2^24 и не сводит пару 127/128 с весом
/// 1/3 к нулю. Для степеней двойки накопленная ошибка не превышает ~3e-6 от `255 · масса`; порог
/// `1e-4` — с запасом около ×30 над ней и примерно на два порядка ниже шага 8-битного квантования
/// направления (`2/255`). Средняя длина ниже `1e-4` уже не задаёт направление данными.
const NORMAL_ZERO_RELATIVE: f64 = 1e-4;

pub(crate) fn material_sampler_info(anisotropy: Option<f32>) -> vk::SamplerCreateInfo<'static> {
    let mut info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
        .address_mode_u(vk::SamplerAddressMode::REPEAT)
        .address_mode_v(vk::SamplerAddressMode::REPEAT)
        .address_mode_w(vk::SamplerAddressMode::REPEAT)
        .min_lod(0.0)
        .max_lod(vk::LOD_CLAMP_NONE);
    info = match anisotropy {
        Some(max_anisotropy) => info.anisotropy_enable(true).max_anisotropy(max_anisotropy),
        None => info.anisotropy_enable(false).max_anisotropy(1.0),
    };
    info
}

/// Фильтрация материалов без повтора: край картинки проектора не смешивается с противоположным.
pub(crate) fn projector_sampler_info(anisotropy: Option<f32>) -> vk::SamplerCreateInfo<'static> {
    material_sampler_info(anisotropy)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
}

pub(crate) fn sampler_anisotropy(supported: bool, device_limit: f32) -> Option<f32> {
    if supported {
        Some(16.0_f32.min(device_limit))
    } else {
        None
    }
}

pub(crate) fn texture_format(color_space: TextureColorSpace) -> vk::Format {
    match color_space {
        TextureColorSpace::Srgb => SRGB_TEXTURE_FORMAT,
        TextureColorSpace::Linear => LINEAR_TEXTURE_FORMAT,
    }
}

pub(crate) fn texture_format_reasons(
    srgb_features: vk::FormatFeatureFlags,
    linear_features: vk::FormatFeatureFlags,
) -> Vec<String> {
    [
        ("R8G8B8A8_SRGB", srgb_features),
        ("R8G8B8A8_UNORM", linear_features),
    ]
    .into_iter()
    .filter_map(|(format, features)| {
        let missing = missing_texture_format_features(features);
        (!missing.is_empty()).then(|| {
            format!(
                "{format} не поддерживает возможности: {}",
                missing.join(", ")
            )
        })
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_array_view_stays_2d_array_with_one_layer() {
        assert_eq!(
            image_view_type(ImageShape::Array, 1),
            vk::ImageViewType::TYPE_2D_ARRAY
        );
        assert_eq!(
            image_view_type(ImageShape::Flat, 1),
            vk::ImageViewType::TYPE_2D
        );
    }
}
