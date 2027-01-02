//! Картинки и видео проекторов: слои общего `texture2DArray` и упаковка луча для шейдеров.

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
    /// Номер кадра видео, который нужен в слое; у текстуры всегда 0.
    revision: u64,
    /// Номер кадра, записанного в слой успешной отправкой; `None` — в слое чужая картинка.
    filled: Option<u64>,
}

/// Последний кадр видео проектора. Пиксели остаются на CPU: после вытеснения слоя и неудачной
/// отправки кадр заливается снова, даже если видео стоит.
pub(crate) struct ProjectorVideo {
    extent: vk::Extent2D,
    rgba: Vec<u8>,
    revision: u64,
    /// Кадр в исходном размере, из которого заливается слой. Создаётся при первой заливке.
    image: Option<DeviceImage>,
}

/// Заливка слоя кадром видео в command buffer кадра.
pub(crate) struct ProjectorUpload {
    staging: vk::Buffer,
    offset: u64,
    frame: vk::Image,
    extent: vk::Extent2D,
    layers: vk::Image,
    layer: u32,
}

/// Источник, его пропорции и номер кадра.
type WantedSource = (ProjectorSource, f32, u64);

/// Назначение источников слоям. Слой закреплён, пока источник нужен хотя бы одному виду.
#[derive(Clone, Default)]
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
    /// Вызывается один раз на отправку с источниками всех её видов.
    pub(crate) fn assign(&mut self, wanted: &[WantedSource]) {
        self.submission += 1;
        // Сначала отмечаются занятые слои, чтобы новый источник не вытеснил нужный.
        for slot in self.slots.iter_mut().flatten() {
            if let Some(&(_, aspect, revision)) =
                wanted.iter().find(|(source, ..)| *source == slot.source)
            {
                slot.last_used = self.submission;
                slot.aspect = aspect;
                slot.revision = revision;
            }
        }
        for &(source, aspect, revision) in wanted {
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
                    revision,
                    filled: None,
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

    /// У источника нет слоя: слоёв не хватило или видео ещё не дало кадра.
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

    /// Слои, в которых уже есть картинка их источника. Запекание зондов идёт до command buffer
    /// кадра: слой видео, который он только зальёт, для зондов тёмный.
    pub(crate) fn filled(&self) -> Self {
        let mut filled = self.clone();
        for slot in &mut filled.slots {
            *slot = slot.filter(|slot| slot.filled.is_some());
        }
        filled
    }

    /// Слои этой отправки, в которые ещё не записан нужный кадр.
    fn unfilled(&self) -> Vec<(u32, ProjectorSource)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(layer, slot)| slot.map(|slot| (layer as u32, slot)))
            .filter(|(_, slot)| {
                slot.filled != Some(slot.revision) && slot.last_used == self.submission
            })
            .map(|(layer, slot)| (layer, slot.source))
            .collect()
    }

    /// Отправка, которая записывала слои `layers`, удалась. Без этого вызова они заливаются заново.
    pub(crate) fn finish_fill(&mut self, layers: &[(u32, ProjectorSource)]) {
        for &(layer, _) in layers {
            if let Some(slot) = &mut self.slots[layer as usize] {
                slot.filled = Some(slot.revision);
            }
        }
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

/// Заливает слой `layer` картинкой `source` размера `source_extent` и строит его mip-уровни.
/// `source` доступен для чтения шейдерам до и после вызова.
fn record_fill(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    image: vk::Image,
    layer: u32,
    source: vk::Image,
    source_extent: vk::Extent2D,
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
    let source_level = source_mip(source_extent);
    let source_range = color_mip_subresource_range(source_level, 1);
    pipeline_barrier(
        device,
        command_buffer,
        texture_image_barrier(
            source,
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
        source,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        texture_mip_blit_region(
            source_level,
            mip_extent(source_extent.width, source_extent.height, source_level),
            base,
        ),
        0,
    );
    pipeline_barrier(
        device,
        command_buffer,
        texture_mip_shader_barrier(source, source_range),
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

/// Записывает новые кадры видео в слои: staging → изображение размера кадра → слой с mip.
/// Вызывается до первого прохода, который читает слои.
pub(crate) fn record_projector_uploads(
    device: &ash::Device,
    command_buffer: vk::CommandBuffer,
    uploads: &[ProjectorUpload],
) {
    for upload in uploads {
        let range = color_mip_subresource_range(0, 1);
        // Прошлый кадр в полёте мог заливать слой из этого же изображения.
        pipeline_barrier(
            device,
            command_buffer,
            texture_image_barrier(
                upload.frame,
                range,
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::NONE,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
            ),
        );
        let region = [vk::BufferImageCopy::default()
            .buffer_offset(upload.offset)
            .image_subresource(color_subresource_layers())
            .image_extent(vk::Extent3D {
                width: upload.extent.width,
                height: upload.extent.height,
                depth: 1,
            })];
        // SAFETY: staging of this frame slot holds the whole frame at a texel-aligned offset and
        // the image has the same extent and is in the transfer-dst layout.
        unsafe {
            device.cmd_copy_buffer_to_image(
                command_buffer,
                upload.staging,
                upload.frame,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &region,
            )
        };
        pipeline_barrier(
            device,
            command_buffer,
            texture_image_barrier(
                upload.frame,
                range,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                vk::PipelineStageFlags2::COPY,
                vk::AccessFlags2::TRANSFER_WRITE,
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ),
        );
        record_fill(
            device,
            command_buffer,
            upload.layers,
            upload.layer,
            upload.frame,
            upload.extent,
        );
    }
}

/// Источник видео для назначения слоя; `None` — кадра ещё не было, и луч тёмный.
fn wanted_video(videos: &HashMap<u64, ProjectorVideo>, key: u64) -> Option<WantedSource> {
    let video = videos.get(&key)?;
    let aspect = video.extent.width as f32 / video.extent.height as f32;
    Some((ProjectorSource::Video(key), aspect, video.revision))
}

/// Проверяет кадр видео и запоминает его последним. Возвращает изображение прежнего размера.
fn store_video(
    videos: &mut HashMap<u64, ProjectorVideo>,
    key: u64,
    [width, height]: [u32; 2],
    rgba: Vec<u8>,
) -> Result<Option<DeviceImage>, RenderError> {
    if width == 0 || height == 0 || width.max(height) > LAYER_SIZE {
        return Err(RenderError::InvalidTexture(format!(
            "projector video frame {width}x{height} must fit {LAYER_SIZE} pixels"
        )));
    }
    if rgba.len() != width as usize * height as usize * 4 {
        return Err(RenderError::InvalidTexture(format!(
            "projector video frame {width}x{height} has {} bytes",
            rgba.len()
        )));
    }
    let extent = vk::Extent2D { width, height };
    let (revision, image, replaced) = match videos.remove(&key) {
        Some(old) if old.extent == extent => (old.revision + 1, old.image, None),
        Some(old) => (old.revision + 1, None, old.image),
        None => (1, None, None),
    };
    videos.insert(
        key,
        ProjectorVideo {
            extent,
            rgba,
            revision,
            image,
        },
    );
    Ok(replaced)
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

    /// Передаёт новый кадр видео проекторов с источником `ProjectorSource::Video(key)`: RGBA8 sRGB
    /// строками сверху вниз, не больше 1024 пикселей по большей стороне. Кадр заливается вместе со
    /// следующим кадром рендера, который его показывает, и не ждёт GPU.
    pub fn set_projector_video(
        &mut self,
        key: u64,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Result<(), RenderError> {
        let replaced = store_video(&mut self.projector_videos, key, [width, height], rgba)?;
        if let Some(image) = replaced {
            self.retired
                .retire(RetiredResource::Image(Box::new(image)), 0);
        }
        Ok(())
    }

    /// Забывает видео `key`: его проекторы тёмные до следующего кадра.
    pub fn remove_projector_video(&mut self, key: u64) {
        if let Some(image) = self
            .projector_videos
            .remove(&key)
            .and_then(|video| video.image)
        {
            self.retired
                .retire(RetiredResource::Image(Box::new(image)), 0);
        }
        self.projector_slots.release(ProjectorSource::Video(key));
    }

    /// Размер последнего кадра видео `key`; `None` — кадра ещё не было.
    pub fn projector_video_size(&self, key: u64) -> Option<[u32; 2]> {
        let extent = self.projector_videos.get(&key)?.extent;
        Some([extent.width, extent.height])
    }

    /// Проверяет источники проекторов всех видов отправки и закрепляет за ними слои.
    pub(crate) fn assign_projectors(&mut self, frames: &[&Frame<'_>]) -> Result<(), RenderError> {
        let mut wanted: Vec<WantedSource> = Vec::new();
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
            if wanted.iter().any(|(listed, ..)| listed == source) {
                continue;
            }
            let id = match *source {
                ProjectorSource::Texture(id) => id,
                ProjectorSource::Video(key) => {
                    wanted.extend(wanted_video(&self.projector_videos, key));
                    continue;
                }
            };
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
            wanted.push((*source, aspect, 0));
        }
        self.projector_slots.assign(&wanted);
        Ok(())
    }

    /// Создаёт массив слоёв при первом проекторе с источником. Только тогда ждёт GPU.
    fn ensure_projector_image(&mut self) -> Result<vk::Image, RenderError> {
        if let Some(image) = &self.projector_image {
            return Ok(image.image);
        }
        let device = self.device()?;
        let mips = mip_level_count(LAYER_SIZE, LAYER_SIZE);
        let image = DeviceImage::new_array_without_layer_views(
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
        )?;
        self.submit_once(|cmd| {
            record_initial_layout(device, cmd, image.image, mips, LAYERS as u32)
        })?;
        Ok(self.projector_image.insert(image).image)
    }

    /// Записывает новые текстуры в их слои. Вызывается до запекания зондов: оно читает слои раньше
    /// command buffer кадра.
    pub(crate) fn fill_projectors(&mut self) -> Result<(), RenderError> {
        let mut layers = self.projector_slots.unfilled();
        layers.retain(|(_, source)| matches!(source, ProjectorSource::Texture(_)));
        if layers.is_empty() {
            return Ok(());
        }
        let mut sources = Vec::with_capacity(layers.len());
        for &(layer, source) in &layers {
            let ProjectorSource::Texture(id) = source else {
                continue;
            };
            let texture = self.textures[id.0]
                .clone()
                .ok_or(RenderError::InvalidState("projector texture отсутствует"))?;
            // Обычно пачка уже отправлена началом кадра; здесь остаётся отложенная из-за нехватки памяти.
            self.flush_upload_serial(texture.upload_serial)?;
            sources.push((layer, texture));
        }
        let image = self.ensure_projector_image()?;
        let device = self.device()?;
        self.submit_once(|cmd| {
            for (layer, texture) in &sources {
                record_fill(
                    device,
                    cmd,
                    image,
                    *layer,
                    texture.image.image,
                    texture.extent,
                );
            }
        })?;
        self.projector_slots.finish_fill(&layers);
        Ok(())
    }

    /// Готовит заливку новых кадров видео в command buffer слота `frame_slot`. Вызывается после
    /// ожидания его fence: staging слота GPU уже не читает. Слои считаются записанными после
    /// успешной отправки кадра, см. `submit_and_present`.
    pub(crate) fn prepare_projector_uploads(
        &mut self,
        frame_slot: usize,
    ) -> Result<Vec<ProjectorUpload>, RenderError> {
        self.projector_fills = self.projector_slots.unfilled();
        if self.projector_fills.is_empty() {
            return Ok(Vec::new());
        }
        let layers = self.ensure_projector_image()?;
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        let mut size = 0;
        for (_, source) in &self.projector_fills {
            if let ProjectorSource::Video(key) = source {
                size += self.projector_videos[key].rgba.len();
            }
        }
        let staging = &mut self.frames[frame_slot].projector_staging;
        if staging.capacity < size {
            let capacity = size.next_power_of_two();
            staging.buffer = Some(HostBuffer::new_empty(
                &instance,
                &device,
                self.physical_device,
                vk::BufferUsageFlags::TRANSFER_SRC,
                capacity,
            )?);
            staging.capacity = capacity;
        }
        let staging = staging
            .buffer
            .as_ref()
            .ok_or(RenderError::InvalidState("projector staging отсутствует"))?;
        let mut offset = 0;
        let mut uploads = Vec::with_capacity(self.projector_fills.len());
        for &(layer, source) in &self.projector_fills {
            let ProjectorSource::Video(key) = source else {
                continue;
            };
            let Some(video) = self.projector_videos.get_mut(&key) else {
                continue;
            };
            if video.image.is_none() {
                video.image = Some(DeviceImage::new(
                    &instance,
                    &device,
                    self.physical_device,
                    video.extent,
                    LAYER_FORMAT,
                    vk::ImageUsageFlags::SAMPLED
                        | vk::ImageUsageFlags::TRANSFER_SRC
                        | vk::ImageUsageFlags::TRANSFER_DST,
                    color_mip_subresource_range(0, 1),
                )?);
            }
            let Some(frame) = &video.image else {
                continue;
            };
            staging.write_at(offset, &video.rgba)?;
            uploads.push(ProjectorUpload {
                staging: staging.buffer,
                offset: offset as u64,
                frame: frame.image,
                extent: video.extent,
                layers,
                layer,
            });
            offset += video.rgba.len();
        }
        Ok(uploads)
    }
}

#[cfg(test)]
mod tests;
