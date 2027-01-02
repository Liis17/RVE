//! Картинки проекторов: слои общего `texture2DArray` и упаковка луча для шейдеров.

use crate::*;

/// Картинок, которые одновременно светят во всех видах одной отправки.
const LAYERS: usize = 8;
const LAYER_SIZE: u32 = 1024;
const LAYER_FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;
/// Флаг прямоугольного луча в `shadow_params.w`; младшие биты — слой + 1. Совпадает с GLSL.
const RECT_FLAG: u32 = 256;
/// Предел угла проекции; совпадает с `engine_scene::SPOT_SHADOW_MAX_FOV`.
const MAX_FOV: f64 = std::f64::consts::PI - 0.01;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Slot {
    source: ProjectorSource,
    /// Ширина картинки к высоте: сам слой квадратный.
    aspect: f32,
    last_used: u64,
    /// Слой записан успешной отправкой.
    filled: bool,
}

/// Назначение источников слоям. Слой закреплён, пока источник нужен хотя бы одному виду.
#[derive(Default)]
pub(crate) struct ProjectorSlots {
    slots: [Option<Slot>; LAYERS],
    submission: u64,
    warned: Vec<ProjectorSource>,
}

/// Ограничивает угол проектора пределом проекции теней: за ним нет ни картинки, ни карты теней.
pub(crate) fn limit_projector_cosine(cosine: f32) -> f32 {
    cosine.max((MAX_FOV * 0.5).cos() as f32)
}

impl ProjectorSlots {
    /// Вызывается один раз на отправку с источниками всех её видов и их пропорциями.
    pub(crate) fn assign(&mut self, wanted: &[(ProjectorSource, f32)]) {
        self.submission += 1;
        // Сначала отмечаются занятые слои, чтобы новый источник не вытеснил нужный.
        for slot in self.slots.iter_mut().flatten() {
            if wanted.iter().any(|(source, _)| *source == slot.source) {
                slot.last_used = self.submission;
            }
        }
        for &(source, aspect) in wanted {
            if self.get(source).is_some() {
                continue;
            }
            let submission = self.submission;
            let free = self
                .slots
                .iter_mut()
                .filter(|slot| slot.is_none_or(|slot| slot.last_used != submission))
                .min_by_key(|slot| slot.map_or(0, |slot| slot.last_used));
            if let Some(slot) = free {
                *slot = Some(Slot {
                    source,
                    aspect,
                    last_used: submission,
                    filled: false,
                });
            } else if !self.warned.contains(&source) {
                self.warned.push(source);
                log::warn!("projector limit {LAYERS}: {source:?} does not light the scene");
            }
        }
    }

    fn get(&self, source: ProjectorSource) -> Option<(u32, f32)> {
        self.slots.iter().enumerate().find_map(|(layer, slot)| {
            slot.filter(|slot| slot.source == source)
                .map(|slot| (layer as u32, slot.aspect))
        })
    }

    /// Картинке источника не хватило слоя.
    pub(crate) fn is_dark(&self, light: LocalLight) -> bool {
        matches!(
            light,
            LocalLight::Spot {
                projector: Some(SpotProjector {
                    source: Some(source),
                    ..
                }),
                ..
            } if self.get(source).is_none()
        )
    }

    /// Слои этой отправки, картинка которых ещё не записана.
    fn unfilled(&self) -> Vec<(u32, ProjectorSource)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(layer, slot)| slot.map(|slot| (layer as u32, slot)))
            .filter(|(_, slot)| !slot.filled && slot.last_used == self.submission)
            .map(|(layer, slot)| (layer, slot.source))
            .collect()
    }

    /// Итог отправки, которая записывала слои `layers`: после неудачи они заливаются заново.
    fn finish_fill(
        &mut self,
        layers: &[(u32, ProjectorSource)],
        result: Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        result?;
        for &(layer, _) in layers {
            if let Some(slot) = &mut self.slots[layer as usize] {
                slot.filled = true;
            }
        }
        Ok(())
    }

    pub(crate) fn release(&mut self, source: ProjectorSource) {
        for slot in &mut self.slots {
            if slot.is_some_and(|slot| slot.source == source) {
                *slot = None;
            }
        }
        self.warned.retain(|warned| *warned != source);
    }

    /// Дописывает проектор в упакованный spot с косинусами углов в `cone_params.xy`. Источники без
    /// слоя убирает [`Self::is_dark`] до упаковки.
    pub(crate) fn pack(&self, projector: SpotProjector, light: &mut GpuLocalLight) {
        let (layer, aspect) = match projector.source {
            None => (0, 1.0),
            Some(source) => match self.get(source) {
                Some((layer, aspect)) => (layer + 1, aspect),
                None => {
                    // Источнику не хватило слоя: луч тёмный, а не белый.
                    light.color_intensity = [0.0; 4];
                    return;
                }
            },
        };
        let tangent = |cosine: f32| f64::from(cosine).acos().tan().max(1e-4);
        let [inner, outer] = [light.cone_params[0], light.cone_params[1]].map(tangent);
        let aspect = f64::from(aspect);
        let half = match projector.shape {
            ProjectorShape::Cone => [outer * aspect.max(1.0), outer / aspect.min(1.0)],
            ProjectorShape::Rect => {
                let height = outer / aspect.hypot(1.0);
                [height * aspect, height]
            }
        };
        light.cone_params[2] = half[0].recip() as f32;
        light.cone_params[3] = half[1].recip() as f32;
        let [x, y, z] = projector.right;
        light.projector_right = [x, y, z, (inner / outer) as f32];
        let rect = match projector.shape {
            ProjectorShape::Cone => 0,
            ProjectorShape::Rect => RECT_FLAG,
        };
        light.shadow_params[3] = layer | rect;
    }
}

/// Самый мелкий уровень источника, который не меньше слоя по обеим сторонам.
fn source_mip(extent: vk::Extent2D) -> u32 {
    (extent.width.min(extent.height) / LAYER_SIZE)
        .checked_ilog2()
        .unwrap_or(0)
}

fn layer_range(layer: u32, mip: u32, mips: u32) -> vk::ImageSubresourceRange {
    color_mip_subresource_range(mip, mips).base_array_layer(layer)
}

/// Заливает слой `layer` картинкой `source` и строит его mip-уровни.
fn record_fill(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: vk::Image,
    layer: u32,
    source: &Texture,
) {
    let mips = mip_level_count(LAYER_SIZE, LAYER_SIZE);
    // Прежнее содержимое слоя не нужно, но кадры в полёте ещё могут его читать.
    pipeline_barrier(
        device,
        command_buffer,
        texture_image_barrier(
            image,
            layer_range(layer, 0, mips),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::NONE,
            vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_WRITE,
        ),
    );
    let source_level = source_mip(source.extent);
    let source_range = color_mip_subresource_range(source_level, 1);
    pipeline_barrier(
        device,
        command_buffer,
        texture_image_barrier(
            source.image.image,
            source_range,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::NONE,
            vk::PipelineStageFlags2::BLIT,
            vk::AccessFlags2::TRANSFER_READ,
        ),
    );
    let blit = |from, from_layout, mut region: vk::ImageBlit, level| {
        region.dst_subresource.mip_level = level;
        region.dst_subresource.base_array_layer = layer;
        // SAFETY: both subresources are distinct, in bounds and in the given transfer layouts; the
        // formats support linear blits (checked when the device was selected).
        unsafe {
            device.cmd_blit_image(
                command_buffer,
                from,
                from_layout,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[region],
                vk::Filter::LINEAR,
            )
        };
    };
    let base = mip_extent(LAYER_SIZE, LAYER_SIZE, 0);
    blit(
        source.image.image,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        texture_mip_blit_region(
            source_level,
            mip_extent(source.extent.width, source.extent.height, source_level),
            base,
        ),
        0,
    );
    pipeline_barrier(
        device,
        command_buffer,
        texture_mip_shader_barrier(source.image.image, source_range),
    );
    for level in 1..mips {
        let range = layer_range(layer, level - 1, 1);
        pipeline_barrier(
            device,
            command_buffer,
            texture_mip_source_barrier(image, range),
        );
        let mut region = texture_mip_blit_region(
            level - 1,
            mip_extent(LAYER_SIZE, LAYER_SIZE, level - 1),
            mip_extent(LAYER_SIZE, LAYER_SIZE, level),
        );
        region.src_subresource.base_array_layer = layer;
        blit(image, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, region, level);
        pipeline_barrier(
            device,
            command_buffer,
            texture_mip_shader_barrier(image, range),
        );
    }
    pipeline_barrier(
        device,
        command_buffer,
        texture_mip_destination_shader_barrier(image, layer_range(layer, mips - 1, 1)),
    );
}

/// Переводит новый массив целиком в раскладку чтения: набор кадра ссылается на все его слои.
fn record_initial_layout(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: vk::Image,
    mips: u32,
    layers: u32,
) {
    pipeline_barrier(
        device,
        command_buffer,
        texture_image_barrier(
            image,
            color_mip_subresource_range(0, mips).layer_count(layers),
            vk::ImageLayout::UNDEFINED,
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            vk::PipelineStageFlags2::NONE,
            vk::AccessFlags2::NONE,
            vk::PipelineStageFlags2::FRAGMENT_SHADER,
            vk::AccessFlags2::SHADER_SAMPLED_READ,
        ),
    );
}

impl Renderer {
    /// Заглушка binding 9, пока ни один проектор не показал картинку.
    pub(crate) fn create_projector_fallback(&mut self) -> Result<(), RenderError> {
        let device = self.device()?;
        let image = DeviceImage::new_array_without_layer_views(
            self.instance()?,
            device,
            self.physical_device,
            mip_extent(1, 1, 0),
            LAYER_FORMAT,
            vk::ImageUsageFlags::SAMPLED,
            color_mip_subresource_range(0, 1),
            1,
        )?;
        self.submit_once(|cmd| record_initial_layout(device, cmd, image.image, 1, 1))?;
        self.projector_fallback = Some(image);
        Ok(())
    }

    /// Массив картинок проекторов для binding 9 набора кадра.
    pub(crate) fn projector_view(&self) -> Result<vk::ImageView, RenderError> {
        self.projector_image
            .as_ref()
            .or(self.projector_fallback.as_ref())
            .map(|image| image.view)
            .ok_or(RenderError::InvalidState("projector image отсутствует"))
    }

    /// Проверяет источники проекторов всех видов отправки и закрепляет за ними слои.
    pub(crate) fn assign_projectors(&mut self, frames: &[&Frame<'_>]) -> Result<(), RenderError> {
        let mut wanted = Vec::new();
        for light in frames.iter().flat_map(|frame| frame.lights) {
            let LocalLight::Spot {
                projector:
                    Some(SpotProjector {
                        source: Some(source),
                        ..
                    }),
                ..
            } = light
            else {
                continue;
            };
            if wanted.iter().any(|(listed, _)| listed == source) {
                continue;
            }
            let ProjectorSource::Texture(id) = *source;
            let texture = self
                .textures
                .get(id.0)
                .and_then(Option::as_ref)
                .ok_or_else(|| {
                    RenderError::InvalidTexture(format!("invalid projector texture {}", id.0))
                })?;
            if !texture.transfer_src {
                return Err(RenderError::InvalidTexture(format!(
                    "projector texture {} has no TRANSFER_SRC usage",
                    id.0
                )));
            }
            let aspect = texture.extent.width as f32 / texture.extent.height as f32;
            wanted.push((*source, aspect));
        }
        self.projector_slots.assign(&wanted);
        Ok(())
    }

    /// Записывает новые картинки в их слои. Вызывается до запекания зондов: оно читает слои раньше
    /// command buffer кадра.
    pub(crate) fn fill_projectors(&mut self) -> Result<(), RenderError> {
        let layers = self.projector_slots.unfilled();
        if layers.is_empty() {
            return Ok(());
        }
        let mut sources = Vec::with_capacity(layers.len());
        for &(layer, ProjectorSource::Texture(id)) in &layers {
            let texture = self.textures[id.0]
                .clone()
                .ok_or(RenderError::InvalidState("projector texture отсутствует"))?;
            // Обычно пачка уже отправлена началом кадра; здесь остаётся отложенная из-за нехватки памяти.
            self.flush_upload_serial(texture.upload_serial)?;
            sources.push((layer, texture));
        }
        let device = self.device()?;
        let mips = mip_level_count(LAYER_SIZE, LAYER_SIZE);
        let created = if self.projector_image.is_none() {
            Some(DeviceImage::new_array_without_layer_views(
                self.instance()?,
                device,
                self.physical_device,
                mip_extent(LAYER_SIZE, LAYER_SIZE, 0),
                LAYER_FORMAT,
                vk::ImageUsageFlags::SAMPLED
                    | vk::ImageUsageFlags::TRANSFER_SRC
                    | vk::ImageUsageFlags::TRANSFER_DST,
                color_mip_subresource_range(0, mips),
                LAYERS as u32,
            )?)
        } else {
            None
        };
        let image = created
            .as_ref()
            .or(self.projector_image.as_ref())
            .ok_or(RenderError::InvalidState("projector image отсутствует"))?
            .image;
        let submitted = self.submit_once(|cmd| {
            if created.is_some() {
                record_initial_layout(device, cmd, image, mips, LAYERS as u32);
            }
            for (layer, texture) in &sources {
                record_fill(device, cmd, image, *layer, texture);
            }
        });
        self.projector_slots.finish_fill(&layers, submitted)?;
        if created.is_some() {
            self.projector_image = created;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
