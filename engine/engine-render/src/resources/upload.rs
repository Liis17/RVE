//! Пакетная загрузка сеток, текстур и изображений через staging-буферы.

use crate::*;
use std::sync::atomic::{AtomicBool, Ordering};

static TRANSFER_SUBMISSION_LOGGED: AtomicBool = AtomicBool::new(false);

impl Renderer {
    /// Записывает пиксели через batch staging-буфер в device-local image.
    pub(crate) fn upload_texture(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        color_space: TextureColorSpace,
    ) -> Result<Texture, RenderError> {
        self.upload_texture_with_role(width, height, rgba, color_space, TextureRole::Color)
    }

    /// Для `Normal` mip-цепочка строится на CPU и копируется по уровням; для `Color` — blit на GPU.
    /// `Normal` всегда линейный: проверяется вызывающим кодом.
    pub(crate) fn upload_texture_with_role(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        color_space: TextureColorSpace,
        role: TextureRole,
    ) -> Result<Texture, RenderError> {
        match role {
            TextureRole::Color => {
                let slot = self.reserve_texture_slot()?;
                let (image, upload_serial) = self.upload_image(
                    texture_format(color_space),
                    mip_level_count(width, height),
                    width,
                    height,
                    rgba,
                    MipSource::BaseLevel,
                )?;
                let extent = vk::Extent2D { width, height };
                let mut texture =
                    self.finish_texture(image, color_space, extent, upload_serial, slot);
                texture.transfer_src = true;
                Ok(texture)
            }
            TextureRole::Normal => {
                self.upload_mip_chain(&NormalMipChain::build(width, height, rgba)?)
            }
        }
    }

    /// Загружает готовую mip-цепочку normal map: уровни копируются из staging, GPU их не строит.
    pub(crate) fn upload_mip_chain(
        &mut self,
        chain: &NormalMipChain,
    ) -> Result<Texture, RenderError> {
        let slot = self.reserve_texture_slot()?;
        let (image, upload_serial) = self.upload_image(
            texture_format(TextureColorSpace::Linear),
            chain.mip_levels(),
            chain.width(),
            chain.height(),
            chain.data(),
            MipSource::AllLevels,
        )?;
        let extent = vk::Extent2D {
            width: chain.width(),
            height: chain.height(),
        };
        Ok(self.finish_texture(
            image,
            TextureColorSpace::Linear,
            extent,
            upload_serial,
            slot,
        ))
    }

    /// Место в таблице текстур занимается до загрузки: переполнение не должно её начинать.
    pub(crate) fn reserve_texture_slot(&self) -> Result<Option<BindlessSlot>, RenderError> {
        self.bindless
            .as_ref()
            .map(BindlessMaterials::allocate_texture)
            .transpose()
    }

    pub(crate) fn finish_texture(
        &self,
        image: DeviceImage,
        color_space: TextureColorSpace,
        extent: vk::Extent2D,
        upload_serial: u64,
        slot: Option<BindlessSlot>,
    ) -> Texture {
        if let (Some(bindless), Some(slot)) = (&self.bindless, &slot) {
            bindless.write_texture(slot, image.view);
        }
        Texture {
            reconstruct_z: false,
            image,
            color_space,
            extent,
            transfer_src: false,
            upload_serial,
            slot,
        }
    }

    fn reserve_image_upload(&mut self, len: usize) -> Result<(), RenderError> {
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        let layout = upload_data_layout(0, len, self.upload_alignment).ok_or(
            RenderError::InvalidTexture("размер данных текстуры переполняет DeviceSize".to_owned()),
        )?;
        let capacity = upload_batch_capacity(layout.1, self.upload_alignment).ok_or(
            RenderError::InvalidTexture("размер данных текстуры переполняет DeviceSize".to_owned()),
        )?;
        let must_flush = self.pending_upload.as_ref().is_some_and(|batch| {
            upload_flush_required(
                batch.oversized,
                batch.cursor,
                batch.capacity,
                len,
                self.upload_alignment,
            )
        });
        if must_flush {
            self.flush_uploads()?;
        }
        if self.pending_upload.is_none() {
            self.poll_uploads()?;
            let serial = self.next_upload_serial;
            let next_serial = serial
                .checked_add(1)
                .ok_or(RenderError::InvalidState("upload serial исчерпан"))?;
            self.pending_upload = Some(UploadBatch::new(
                &instance,
                &device,
                self.physical_device,
                self.upload_queues(),
                capacity,
                capacity > DEFAULT_UPLOAD_BATCH_CAPACITY,
                serial,
            )?);
            self.next_upload_serial = next_serial;
        }
        Ok(())
    }

    /// Record one complete array slice in the ordinary transfer batch. Keep the image
    /// alive even if the terrain is cancelled or construction fails before publication.
    pub(crate) fn upload_array_mips(
        &mut self,
        image: &Arc<DeviceImage>,
        layer: u32,
        format: vk::Format,
        [w, h]: [u32; 2],
        data: &[u8],
        staging_limit: Option<usize>,
    ) -> Result<u64, RenderError> {
        let levels = mip_level_count(w, h);
        let mut len = 0;
        let mut copies = Vec::new();
        for n in 0..levels {
            let width = (w >> n).max(1);
            let height = (h >> n).max(1);
            let (x, y) = (width as usize, height as usize);
            let bytes = match format {
                vk::Format::BC7_SRGB_BLOCK | vk::Format::BC5_UNORM_BLOCK => {
                    x.div_ceil(4) * y.div_ceil(4) * 16
                }
                vk::Format::BC4_UNORM_BLOCK => x.div_ceil(4) * y.div_ceil(4) * 8,
                vk::Format::R8_UNORM => x * y,
                _ => x * y * 4,
            };
            copies.push((n, len, bytes, vk::Extent2D { width, height }));
            len += bytes;
        }
        if len != data.len() {
            return Err(RenderError::InvalidTexture(
                "invalid array mip chain".into(),
            ));
        }
        let padded: usize = copies
            .iter()
            .map(|(_, _, bytes, _)| bytes.next_multiple_of(4))
            .sum();
        if let Some(limit) = staging_limit {
            // Only synchronous creation of cooked hierarchy arrays passes a
            // limit. Per-frame uploads and preview never wait on this path.
            loop {
                let pending = self
                    .pending_upload
                    .as_ref()
                    .map(|b| (b.oversized, b.cursor, b.capacity));
                match array_staging_action(
                    padded,
                    self.upload_alignment,
                    limit,
                    self.staging_in_use(),
                    pending,
                )? {
                    StagingAction::Ready => break,
                    StagingAction::Submit => self.flush_uploads()?,
                    StagingAction::Wait => {
                        let fence = self
                            .in_flight_uploads
                            .first()
                            .and_then(|b| b.fence)
                            .ok_or(RenderError::InvalidState("missing terrain upload fence"))?;
                        // SAFETY: the oldest submitted batch retains this fence until poll_uploads.
                        unsafe { self.device()?.wait_for_fences(&[fence], true, u64::MAX) }?;
                        self.poll_uploads()?;
                    }
                }
            }
        }
        self.reserve_image_upload(padded)?;
        let batch = self.pending_upload.as_mut().expect("reserved image upload");
        let (base, end) = upload_data_layout(batch.cursor, padded, self.upload_alignment)
            .expect("reserved staging range");
        let mut cursor = base;
        let mut regions = Vec::with_capacity(copies.len());
        for (level, start, bytes, extent) in copies {
            batch
                .staging
                .write_at(cursor, &data[start..start + bytes])?;
            regions.push((level, cursor, extent));
            cursor += bytes.next_multiple_of(4);
        }
        batch.arrays.push(image.clone());
        batch.record_image_upload(
            image.image,
            w,
            h,
            levels,
            (MipUploadPlan::Copies(regions), base, layer),
            MipSource::AllLevels,
        );
        batch.cursor = end;
        Ok(batch.serial)
    }

    pub(crate) fn upload_image(
        &mut self,
        format: vk::Format,
        mip_levels: u32,
        width: u32,
        height: u32,
        data: &[u8],
        source: MipSource,
    ) -> Result<(DeviceImage, u64), RenderError> {
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        self.reserve_image_upload(data.len())?;
        let image = DeviceImage::new(
            &instance,
            &device,
            self.physical_device,
            vk::Extent2D { width, height },
            format,
            vk::ImageUsageFlags::SAMPLED
                | if source == MipSource::BaseLevel {
                    vk::ImageUsageFlags::TRANSFER_SRC
                } else {
                    vk::ImageUsageFlags::empty()
                }
                | vk::ImageUsageFlags::TRANSFER_DST,
            color_mip_subresource_range(0, mip_levels),
        )?;
        let batch = self
            .pending_upload
            .as_mut()
            .ok_or(RenderError::InvalidState("upload batch отсутствует"))?;
        let layout = upload_data_layout(batch.cursor, data.len(), self.upload_alignment).ok_or(
            RenderError::InvalidTexture("размер данных текстуры переполняет DeviceSize".to_owned()),
        )?;
        batch.staging.write_at(layout.0, data)?;
        let plan = match (source, format) {
            (MipSource::AllLevels, vk::Format::BC4_UNORM_BLOCK) => {
                block_plan(width, height, layout.0, 8)
            }
            (
                MipSource::AllLevels,
                vk::Format::BC5_UNORM_BLOCK
                | vk::Format::BC7_UNORM_BLOCK
                | vk::Format::BC7_SRGB_BLOCK,
            ) => block_plan(width, height, layout.0, 16),
            _ => mip_upload_plan(source, layout.0, width, height, mip_levels),
        };
        batch.record_image_upload(
            image.image,
            width,
            height,
            mip_levels,
            (plan, layout.0, 0),
            source,
        );
        batch.cursor = layout.1;
        let upload_serial = batch.serial;
        Ok((image, upload_serial))
    }

    pub(crate) fn upload_16bit_image(
        &self,
        width: u32,
        height: u32,
        format: vk::Format,
        bytes_per_texel: usize,
        pixels: &[u8],
    ) -> Result<DeviceImage, RenderError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|count| count.checked_mul(bytes_per_texel));
        if width == 0 || height == 0 || expected != Some(pixels.len()) {
            return Err(RenderError::InvalidEnvironment(
                "16-bit image data does not match its dimensions".to_owned(),
            ));
        }
        let device = self.device()?;
        let image = DeviceImage::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::Extent2D { width, height },
            format,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            color_mip_subresource_range(0, 1),
        )?;
        let staging = HostBuffer::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            pixels,
        )?;
        self.submit_once(|command_buffer| {
            pipeline_barrier(
                device,
                command_buffer,
                image_layout_barrier(
                    image.image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::PipelineStageFlags2::NONE,
                    vk::AccessFlags2::NONE,
                    vk::PipelineStageFlags2::TRANSFER,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    color_subresource_range(),
                ),
            );
            let region = [vk::BufferImageCopy::default()
                .buffer_offset(0)
                .image_subresource(color_subresource_layers())
                .image_extent(vk::Extent3D {
                    width,
                    height,
                    depth: 1,
                })];
            // SAFETY: staging contains the checked texel byte count and the image is transfer-dst.
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command_buffer,
                    staging.buffer,
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &region,
                )
            };
            pipeline_barrier(
                device,
                command_buffer,
                image_layout_barrier(
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::PipelineStageFlags2::TRANSFER,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    vk::PipelineStageFlags2::COMPUTE_SHADER
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                    color_subresource_range(),
                ),
            );
        })?;
        Ok(image)
    }

    pub(crate) fn upload_cube_constant(&self, texel: [u16; 4]) -> Result<DeviceImage, RenderError> {
        let device = self.device()?;
        let image = DeviceImage::new_cube(
            self.instance()?,
            device,
            self.physical_device,
            1,
            OFFSCREEN_FORMAT,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
            1,
        )?;
        let mut bytes = Vec::with_capacity(6 * size_of::<[u16; 4]>());
        for _ in 0..6 {
            for channel in texel {
                bytes.extend_from_slice(&channel.to_ne_bytes());
            }
        }
        let staging = HostBuffer::new(
            self.instance()?,
            device,
            self.physical_device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            &bytes,
        )?;
        self.submit_once(|command_buffer| {
            pipeline_barrier(
                device,
                command_buffer,
                image_layout_barrier(
                    image.image,
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::PipelineStageFlags2::NONE,
                    vk::AccessFlags2::NONE,
                    vk::PipelineStageFlags2::TRANSFER,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    color_mip_subresource_range(0, 1).layer_count(6),
                ),
            );
            let region = [vk::BufferImageCopy::default()
                .buffer_offset(0)
                .image_subresource(color_subresource_layers().layer_count(6))
                .image_extent(vk::Extent3D {
                    width: 1,
                    height: 1,
                    depth: 1,
                })];
            // SAFETY: the staging buffer contains one RGBA16F texel for each cube face.
            unsafe {
                device.cmd_copy_buffer_to_image(
                    command_buffer,
                    staging.buffer,
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &region,
                )
            };
            pipeline_barrier(
                device,
                command_buffer,
                image_layout_barrier(
                    image.image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    vk::PipelineStageFlags2::TRANSFER,
                    vk::AccessFlags2::TRANSFER_WRITE,
                    vk::PipelineStageFlags2::FRAGMENT_SHADER
                        | vk::PipelineStageFlags2::COMPUTE_SHADER,
                    vk::AccessFlags2::SHADER_SAMPLED_READ,
                    color_mip_subresource_range(0, 1).layer_count(6),
                ),
            );
        })?;
        Ok(image)
    }

    /// Записывает одноразовый command buffer, отправляет его и ждёт завершения.
    pub(crate) fn submit_once(
        &self,
        record: impl FnOnce(vk::CommandBuffer),
    ) -> Result<(), RenderError> {
        let device = self.device()?;
        let command_pool = self.command_pool()?;
        let allocate_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: the command pool belongs to this device and is used from this thread only.
        let command_buffer = unsafe { device.allocate_command_buffers(&allocate_info) }?[0];
        let result = (|| {
            let begin_info = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            // SAFETY: the command buffer was just allocated and is in the initial state.
            unsafe { device.begin_command_buffer(command_buffer, &begin_info) }?;
            record(command_buffer);
            // SAFETY: recording started above and all commands have been recorded.
            unsafe { device.end_command_buffer(command_buffer) }?;
            // SAFETY: a default fence create info produces an unsignaled fence.
            let fence = unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?;
            let command_infos = [vk::CommandBufferSubmitInfo::default()
                .command_buffer(command_buffer)
                .device_mask(0)];
            let submit_info = [vk::SubmitInfo2::default().command_buffer_infos(&command_infos)];
            // SAFETY: the queue is used only by this renderer thread and the fence is unsignaled.
            let submitted = unsafe { device.queue_submit2(self.queue, &submit_info, fence) }
                // SAFETY: waiting on a fence passed to a successful submit.
                .and_then(|()| unsafe { device.wait_for_fences(&[fence], true, u64::MAX) });
            // SAFETY: the fence is either unsubmitted or already signaled.
            unsafe { device.destroy_fence(fence, None) };
            submitted.map_err(RenderError::from)
        })();
        if result.is_ok() {
            // SAFETY: the submission has completed, so the command buffer is no longer in use.
            unsafe { device.free_command_buffers(command_pool, &[command_buffer]) };
        }
        result
    }

    /// Семейства очередей для новой пачки загрузки.
    pub(crate) fn upload_queues(&self) -> UploadQueues {
        UploadQueues {
            graphics_family: self.queue_family_index,
            transfer_family: self.transfer_queue_family_index,
        }
    }

    /// Startup only. Each successful wait reclaims at least one staging batch.
    pub(crate) fn wait_for_terrain_staging(&mut self) -> Result<(), RenderError> {
        if self.pending_upload.is_some() {
            return self.flush_uploads();
        }
        let fence = self
            .in_flight_uploads
            .first()
            .and_then(|b| b.fence)
            .ok_or(RenderError::InvalidState("terrain staging cannot progress"))?;
        // SAFETY: the batch owns this submitted fence until poll_uploads.
        unsafe {
            self.device()?
                .wait_for_fences(&[fence], true, 5_000_000_000)
        }?;
        self.poll_uploads()
    }
}

/// The ordinary frame flush and explicit retry share this transition. A failed
/// submission keeps its sealed batch. Only a successful submit consumes it.
pub(crate) trait UploadQueue {
    fn submit_upload(&mut self) -> Result<Option<(TerrainId, u64)>, RenderError>;
    fn finish_page_upload(&mut self, owner: TerrainId, serial: u64);
    fn flush_uploads(&mut self) -> Result<(), RenderError> {
        if let Some((owner, serial)) = self.submit_upload()? {
            self.finish_page_upload(owner, serial);
        }
        Ok(())
    }
}

impl UploadQueue for Renderer {
    fn finish_page_upload(&mut self, owner: TerrainId, serial: u64) {
        self.install_submitted_pages(owner, serial);
    }
    fn submit_upload(&mut self) -> Result<Option<(TerrainId, u64)>, RenderError> {
        let device = self.device()?.clone();
        let transfer_queue = self.transfer_queue;
        let Some(batch) = self.pending_upload.as_mut() else {
            return Ok(None);
        };
        if batch.cursor == 0 {
            self.pending_upload.take();
            return Ok(None);
        }
        if let Some(transfer) = batch.transfer.as_mut()
            && transfer.recording
        {
            // SAFETY: the transfer command buffer is recording on the renderer thread and has not been submitted.
            unsafe { device.end_command_buffer(transfer.command_buffer) }?;
            transfer.recording = false;
        }
        if batch.recording {
            // SAFETY: this batch's command buffer is recording on the renderer thread and has not been submitted.
            unsafe { device.end_command_buffer(batch.command_buffer) }?;
            batch.recording = false;
        }
        if batch.fence.is_none() {
            // SAFETY: a default fence is unsignaled and belongs to this upload submission.
            batch.fence =
                Some(unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }?);
        }
        let mut wait_infos = Vec::new();
        if let Some(transfer) = batch.transfer.as_mut() {
            submit_transfer_once(&mut transfer.submitted, || {
                let command_infos = [vk::CommandBufferSubmitInfo::default()
                    .command_buffer(transfer.command_buffer)
                    .device_mask(0)];
                let signal_infos = [vk::SemaphoreSubmitInfo::default()
                    .semaphore(transfer.semaphore)
                    .stage_mask(OWNERSHIP_SEMAPHORE_STAGES)];
                let submit_info = [vk::SubmitInfo2::default()
                    .command_buffer_infos(&command_infos)
                    .signal_semaphore_infos(&signal_infos)];
                // SAFETY: the transfer queue is used only by this renderer thread; the semaphore is unsignaled.
                unsafe { device.queue_submit2(transfer_queue, &submit_info, vk::Fence::null()) }?;
                if !TRANSFER_SUBMISSION_LOGGED.swap(true, Ordering::Relaxed)
                    && let Some(family) = self.transfer_queue_family_index
                {
                    log::info!("first upload batch submitted to transfer queue family {family}");
                }
                Ok(())
            })?;
            wait_infos.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(transfer.semaphore)
                    .stage_mask(OWNERSHIP_SEMAPHORE_STAGES),
            );
        }
        let command_infos = [vk::CommandBufferSubmitInfo::default()
            .command_buffer(batch.command_buffer)
            .device_mask(0)];
        let submit_info = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&wait_infos)
            .command_buffer_infos(&command_infos)];
        let fence = batch.fence.ok_or(RenderError::InvalidState(
            "upload fence отсутствует после создания",
        ))?;
        // SAFETY: the executable batch command buffer and unsignaled fence are owned by this renderer.
        unsafe { device.queue_submit2(self.queue, &submit_info, fence) }?;
        let batch = self.pending_upload.take().ok_or(RenderError::InvalidState(
            "upload batch отсутствует после submit",
        ))?;
        let completion = batch.terrain_owner.map(|owner| (owner, batch.serial));
        self.in_flight_uploads.push(batch);
        Ok(completion)
    }
}

fn retry_page_submission(sealed_page: bool, e: &RenderError) -> bool {
    sealed_page
        && matches!(
            e,
            RenderError::Vulkan(
                vk::Result::ERROR_OUT_OF_HOST_MEMORY | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
            )
        )
}
impl Renderer {
    /// Both the window and offscreen editor views keep drawing the last
    /// complete terrain while an already sealed submission is retryable.
    pub(crate) fn flush_frame_uploads(&mut self) -> Result<(), RenderError> {
        if let Err(e) = self.flush_uploads()
            && !self.retryable_page_upload(&e)
        {
            return Err(e);
        }
        Ok(())
    }

    pub(crate) fn retryable_page_upload(&self, e: &RenderError) -> bool {
        retry_page_submission(
            self.pending_upload.as_ref().is_some_and(|b| {
                b.terrain_owner.is_some()
                    && !b.recording
                    && b.transfer.as_ref().is_none_or(|t| !t.recording)
            }),
            e,
        )
    }

    pub(crate) fn flush_upload_serial(&mut self, serial: u64) -> Result<(), RenderError> {
        if self
            .pending_upload
            .as_ref()
            .is_some_and(|batch| batch.serial == serial)
        {
            self.flush_uploads()?;
        }
        Ok(())
    }

    pub(crate) fn poll_uploads(&mut self) -> Result<(), RenderError> {
        let device = self.device()?.clone();
        let completed = completed_upload_count(self.in_flight_uploads.iter().map(|batch| {
            let fence = batch
                .fence
                .ok_or(RenderError::InvalidState("upload fence отсутствует"))?;
            // SAFETY: each fence belongs to an upload submission on this device.
            unsafe { device.get_fence_status(fence) }.map_err(RenderError::from)
        }))?;
        // Uploads share one queue: only the completed prefix can be reclaimed.
        for batch in self.in_flight_uploads.drain(..completed) {
            self.completed_upload_serial = self.completed_upload_serial.max(batch.serial);
        }
        self.retired.upload_completed(self.completed_upload_serial);
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
enum StagingAction {
    Ready,
    Submit,
    Wait,
}

fn array_staging_action(
    size: usize,
    alignment: usize,
    limit: usize,
    used: usize,
    pending: Option<(bool, usize, usize)>,
) -> Result<StagingAction, RenderError> {
    if let Some((oversized, cursor, capacity)) = pending
        && used <= limit
        && !upload_flush_required(oversized, cursor, capacity, size, alignment)
    {
        return Ok(StagingAction::Ready);
    }
    // Match reserve_image_upload, including the nonzero first offset.
    let required = upload_data_layout(0, size, alignment)
        .and_then(|(_, end)| upload_batch_capacity(end, alignment))
        .ok_or_else(|| RenderError::InvalidTerrain("terrain array staging overflow".into()))?;
    if required > limit {
        return Err(RenderError::InvalidTerrain(
            "single cooked terrain slice exceeds staging budget".into(),
        ));
    }
    Ok(if pending.is_some() {
        StagingAction::Submit
    } else if required > limit.saturating_sub(used) {
        StagingAction::Wait
    } else {
        StagingAction::Ready
    })
}

#[test]
fn terrain_cooked_arrays_progress_with_one_batch_and_reject_oversized_slice() {
    let limit = 64 << 20;
    let (mut pending, mut inflight, mut submits, mut waits) = (None, 0, 0, 0);
    for size in [40, 20, 40, 20, 40, 20].map(|n| n << 20) {
        for attempt in 0..=2 {
            let used = inflight + if pending.is_some() { limit } else { 0 };
            assert!(used <= limit);
            match array_staging_action(size, 256, limit, used, pending).unwrap() {
                StagingAction::Ready => {
                    let cursor = pending.map_or(0, |(_, cursor, _)| cursor);
                    let end = upload_data_layout(cursor, size, 256).unwrap().1;
                    assert!(end <= limit);
                    assert_eq!(inflight, 0);
                    pending = Some((false, end, limit));
                    break;
                }
                StagingAction::Submit => {
                    assert!(pending.take().is_some());
                    inflight = limit;
                    submits += 1;
                }
                StagingAction::Wait => {
                    assert_eq!(inflight, limit);
                    inflight = 0;
                    waits += 1;
                }
            }
            assert!(attempt < 2);
        }
    }
    assert_eq!((submits, waits), (2, 2));
    assert!(array_staging_action(limit, 256, limit, limit, pending).is_err());
    assert_eq!(
        array_staging_action(limit - 256, 256, limit, 0, None).unwrap(),
        StagingAction::Ready
    );
}

pub(crate) fn submit_transfer_once(
    submitted: &mut bool,
    submit: impl FnOnce() -> Result<(), RenderError>,
) -> Result<(), RenderError> {
    if !*submitted {
        submit()?;
        *submitted = true;
    }
    Ok(())
}

#[test]
fn terrain_retry_never_signals_the_same_transfer_semaphore_twice() {
    let mut submitted = false;
    let mut calls = 0;
    let mut graphics = 0;
    let mut attempt = || {
        submit_transfer_once(&mut submitted, || {
            calls += 1;
            Ok(())
        })?;
        graphics += 1;
        if graphics == 1 {
            Err(RenderError::Vulkan(vk::Result::ERROR_OUT_OF_HOST_MEMORY))
        } else {
            Ok(())
        }
    };
    assert!(attempt().is_err());
    attempt().unwrap();
    assert_eq!((calls, graphics), (1, 2));
}

pub(crate) fn completed_upload_count<E>(
    statuses: impl IntoIterator<Item = Result<bool, E>>,
) -> Result<usize, E> {
    let mut count = 0;
    for status in statuses {
        if !status? {
            break;
        }
        count += 1;
    }
    Ok(count)
}

impl MeshBuffers {
    pub(crate) fn index_range(&self, level: u8) -> (u64, u32) {
        self.lod_ranges
            .get(usize::from(level).wrapping_sub(1))
            .copied()
            .unwrap_or((0, self.index_count))
    }
}

pub(crate) struct MeshBuffers {
    pub(crate) lod_ranges: Vec<(u64, u32)>,
    pub(crate) vertex_buffer: DeviceBuffer,
    pub(crate) index_buffer: DeviceBuffer,
    pub(crate) index_count: u32,
    pub(crate) bounds: Option<LocalBounds>,
    pub(crate) upload_serial: u64,
    /// Веса костей; `Some` только у мешей, созданных через `create_skinned_mesh`.
    pub(crate) skin: Option<skin::SkinnedMesh>,
    /// Данные ветра [`TreeVertex`]; `Some` только у мешей, созданных через `create_tree_mesh`.
    pub(crate) tree: Option<DeviceBuffer>,
    pub(crate) leaves: Option<Box<crate::leaves::Source>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MeshUploadLayout {
    pub(crate) vertex_offset: usize,
    pub(crate) index_offset: usize,
    pub(crate) end: usize,
}

pub(crate) fn upload_required_alignment(alignment: usize) -> Option<usize> {
    let alignment = alignment.max(1);
    let mut left = 16;
    let mut right = alignment;
    while right != 0 {
        (left, right) = (right, left % right);
    }
    16usize.checked_div(left)?.checked_mul(alignment)
}

pub(crate) fn align_upload_offset(cursor: usize, alignment: usize) -> Option<usize> {
    let alignment = upload_required_alignment(alignment)?;
    let remainder = cursor % alignment;
    let offset = if cursor < 16 && remainder == 0 {
        alignment
    } else if remainder == 0 {
        cursor
    } else {
        cursor.checked_add(alignment - remainder)?
    };
    u64::try_from(offset).ok()?;
    Some(offset)
}

pub(crate) fn upload_data_layout(
    cursor: usize,
    size: usize,
    alignment: usize,
) -> Option<(usize, usize)> {
    let offset = align_upload_offset(cursor, alignment)?;
    let end = offset.checked_add(size)?;
    u64::try_from(end).ok()?;
    Some((offset, end))
}

pub(crate) fn mesh_upload_layout(
    cursor: usize,
    vertex_size: usize,
    index_size: usize,
    alignment: usize,
) -> Option<MeshUploadLayout> {
    let (vertex_offset, vertex_end) = upload_data_layout(cursor, vertex_size, alignment)?;
    let (index_offset, end) = upload_data_layout(vertex_end, index_size, alignment)?;
    Some(MeshUploadLayout {
        vertex_offset,
        index_offset,
        end,
    })
}

pub(crate) fn upload_batch_capacity(required_size: usize, alignment: usize) -> Option<usize> {
    Some(DEFAULT_UPLOAD_BATCH_CAPACITY.max(align_upload_offset(required_size, alignment)?))
}

pub(crate) fn upload_batch_flush_required(
    cursor: usize,
    vertex_size: usize,
    index_size: usize,
    alignment: usize,
    capacity: usize,
) -> Option<bool> {
    Some(mesh_upload_layout(cursor, vertex_size, index_size, alignment)?.end > capacity)
}

/// Нужно ли отправить пачку перед записью данных текстуры размером `data_len`.
pub(crate) fn upload_flush_required(
    oversized: bool,
    cursor: usize,
    capacity: usize,
    data_len: usize,
    alignment: usize,
) -> bool {
    oversized
        || upload_data_layout(cursor, data_len, alignment).is_none_or(|(_, end)| end > capacity)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MipSource {
    BaseLevel,
    AllLevels,
}

/// Способ записи mip-уровней текстуры из staging.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MipUploadPlan {
    /// Копируется только базовый уровень, остальные строит GPU blit-ом.
    Blit,
    /// Каждый уровень копируется из staging: `(уровень, абсолютное смещение буфера, размер)`.
    Copies(Vec<(u32, usize, vk::Extent2D)>),
}

fn block_plan(width: u32, height: u32, mut offset: usize, block: usize) -> MipUploadPlan {
    MipUploadPlan::Copies(
        (0..mip_level_count(width, height))
            .map(|n| {
                let w = (width >> n).max(1);
                let h = (height >> n).max(1);
                let start = offset;
                offset += w.div_ceil(4) as usize * h.div_ceil(4) as usize * block;
                (
                    n,
                    start,
                    vk::Extent2D {
                        width: w,
                        height: h,
                    },
                )
            })
            .collect(),
    )
}

#[test]
fn block_offsets_include_partial_edges() {
    let MipUploadPlan::Copies(c) = block_plan(7, 9, 16, 8) else {
        panic!()
    };
    assert_eq!(c.iter().map(|v| v.1).collect::<Vec<_>>(), [16, 64, 72, 80]);
}

pub(crate) fn mip_upload_plan(
    source: MipSource,
    base_offset: usize,
    width: u32,
    height: u32,
    mip_levels: u32,
) -> MipUploadPlan {
    match source {
        MipSource::BaseLevel => MipUploadPlan::Blit,
        MipSource::AllLevels => MipUploadPlan::Copies(
            mip_chain_layout(width, height, mip_levels)
                .into_iter()
                .map(|(level, offset, extent)| (level, base_offset + offset, extent))
                .collect(),
        ),
    }
}

/// Семейства очередей, между которыми делится пачка загрузки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct UploadQueues {
    pub(crate) graphics_family: u32,
    /// Отдельное семейство копирований; `None` — всё записывается в graphics queue.
    pub(crate) transfer_family: Option<u32>,
}

impl UploadQueues {
    /// Передача владения из семейства копирований в graphics; без отдельного семейства её нет.
    pub(crate) fn ownership(self) -> Option<OwnershipTransfer> {
        self.transfer_family
            .filter(|&family| family != self.graphics_family)
            .map(|family| OwnershipTransfer {
                src_family: family,
                dst_family: self.graphics_family,
            })
    }
}

/// Queue family ownership transfer ресурса после копирования.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwnershipTransfer {
    pub(crate) src_family: u32,
    pub(crate) dst_family: u32,
}

/// Стадии сигнала и ожидания семафора между release и acquire.
///
/// Без `VK_KHR_maintenance8` операции release/acquire не принадлежат определённой стадии,
/// и спецификация допускает для их синхронизации семафором только `ALL_COMMANDS`.
pub(crate) const OWNERSHIP_SEMAPHORE_STAGES: vk::PipelineStageFlags2 =
    vk::PipelineStageFlags2::ALL_COMMANDS;

/// Делит барьер «копирование → потребитель» на release в очереди копирования и acquire в graphics.
///
/// Release сохраняет первую область синхронизации (dst игнорируется спецификацией и обнуляется),
/// acquire — вторую (src покрывает ожидание семафора). Layout-переход записан в обоих одинаково.
/// Без передачи владения исходный барьер возвращается как acquire.
pub(crate) fn split_image_barrier(
    barrier: vk::ImageMemoryBarrier2<'static>,
    ownership: Option<OwnershipTransfer>,
) -> (
    Option<vk::ImageMemoryBarrier2<'static>>,
    vk::ImageMemoryBarrier2<'static>,
) {
    let Some(ownership) = ownership else {
        return (None, barrier);
    };
    let barrier = barrier
        .src_queue_family_index(ownership.src_family)
        .dst_queue_family_index(ownership.dst_family);
    let release = barrier
        .dst_stage_mask(vk::PipelineStageFlags2::NONE)
        .dst_access_mask(vk::AccessFlags2::NONE);
    let acquire = barrier
        .src_stage_mask(vk::PipelineStageFlags2::NONE)
        .src_access_mask(vk::AccessFlags2::NONE);
    (Some(release), acquire)
}

/// Буферный вариант [`split_image_barrier`].
pub(crate) fn split_buffer_barrier(
    barrier: vk::BufferMemoryBarrier2<'static>,
    ownership: Option<OwnershipTransfer>,
) -> (
    Option<vk::BufferMemoryBarrier2<'static>>,
    vk::BufferMemoryBarrier2<'static>,
) {
    let Some(ownership) = ownership else {
        return (None, barrier);
    };
    let barrier = barrier
        .src_queue_family_index(ownership.src_family)
        .dst_queue_family_index(ownership.dst_family);
    let release = barrier
        .dst_stage_mask(vk::PipelineStageFlags2::NONE)
        .dst_access_mask(vk::AccessFlags2::NONE);
    let acquire = barrier
        .src_stage_mask(vk::PipelineStageFlags2::NONE)
        .src_access_mask(vk::AccessFlags2::NONE);
    (Some(release), acquire)
}

/// Барьеры «копия → вершинный/индексный вход» для буферов меша.
///
/// Исходные вершины skinned-меша дополнительно читает compute skinning.
pub(crate) fn mesh_upload_barriers(
    vertex_buffer: vk::Buffer,
    vertex_size: usize,
    index_buffer: vk::Buffer,
    index_size: usize,
    skinned: bool,
) -> [vk::BufferMemoryBarrier2<'static>; 2] {
    let (vertex_stage, vertex_access) = if skinned {
        (
            vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT
                | vk::PipelineStageFlags2::COMPUTE_SHADER,
            vk::AccessFlags2::VERTEX_ATTRIBUTE_READ | vk::AccessFlags2::SHADER_STORAGE_READ,
        )
    } else {
        (
            vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT,
            vk::AccessFlags2::VERTEX_ATTRIBUTE_READ,
        )
    };
    let copied = |buffer, size: usize, stage, access| {
        vk::BufferMemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::COPY)
            .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
            .dst_stage_mask(stage)
            .dst_access_mask(access)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .buffer(buffer)
            .offset(0)
            .size(size as vk::DeviceSize)
    };
    [
        copied(vertex_buffer, vertex_size, vertex_stage, vertex_access),
        copied(
            index_buffer,
            index_size,
            vk::PipelineStageFlags2::INDEX_INPUT,
            vk::AccessFlags2::INDEX_READ,
        ),
    ]
}

/// Барьеры загрузки изображения по очередям.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageUploadBarriers {
    /// UNDEFINED → TRANSFER_DST на всю цепочку в очереди копирования.
    pub(crate) before_copy: vk::ImageMemoryBarrier2<'static>,
    /// Release в очереди копирования после копий.
    pub(crate) release: Option<vk::ImageMemoryBarrier2<'static>>,
    /// Первый барьер в graphics queue после копий.
    ///
    /// Для `Normal` переводит цепочку в SHADER_READ_ONLY; для `Color` с передачей владения
    /// принимает цепочку в TRANSFER_DST перед blit-ами, без неё — `None`.
    pub(crate) acquire: Option<vk::ImageMemoryBarrier2<'static>>,
}

pub(crate) fn image_upload_barriers(
    image: vk::Image,
    mip_levels: u32,
    source: MipSource,
    ownership: Option<OwnershipTransfer>,
) -> ImageUploadBarriers {
    let range = color_mip_subresource_range(0, mip_levels);
    let mut before_copy = texture_upload_barrier(image, mip_levels);
    let mut published = texture_mip_destination_shader_barrier(image, range);
    if ownership.is_some() {
        // Очередь без GRAPHICS не выполняет blit: в её барьерах только стадия копирования.
        before_copy = before_copy.dst_stage_mask(vk::PipelineStageFlags2::COPY);
        published = published.src_stage_mask(vk::PipelineStageFlags2::COPY);
    }
    let (release, acquire) = match source {
        MipSource::AllLevels => {
            let (release, acquire) = split_image_barrier(published, ownership);
            (release, Some(acquire))
        }
        MipSource::BaseLevel if ownership.is_some() => {
            // Уровень 0 скопирован, остальные заполнят blit-ы graphics queue: layout не меняется.
            let keep = vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY | vk::PipelineStageFlags2::BLIT)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_READ | vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .image(image)
                .subresource_range(range);
            let (release, acquire) = split_image_barrier(keep, ownership);
            (release, Some(acquire))
        }
        MipSource::BaseLevel => (None, None),
    };
    ImageUploadBarriers {
        before_copy,
        release,
        acquire,
    }
}

/// Command buffer и семафор части пачки в отдельной transfer queue.
pub(crate) struct TransferCommands {
    pub(crate) command_pool: vk::CommandPool,
    pub(crate) command_buffer: vk::CommandBuffer,
    /// Сигналится после release-барьеров; graphics-часть ждёт его перед acquire.
    pub(crate) semaphore: vk::Semaphore,
    pub(crate) recording: bool,
    pub(crate) submitted: bool,
}

/// Записываемая пачка копирований и её staging память.
///
/// С отдельной transfer queue копии и release-барьеры пишутся в `transfer`, а acquire,
/// blit-ы mip-цепочек `Color` и барьеры к шейдерам — в graphics `command_buffer`.
/// Fence сигналит graphics-часть, которая ждёт семафор transfer-части, поэтому одного
/// fence достаточно для освобождения staging и обоих command pool.
pub(crate) struct UploadBatch {
    arrays: Vec<Arc<DeviceImage>>,
    pub(crate) device: ash::Device,
    pub(crate) command_pool: vk::CommandPool,
    pub(crate) command_buffer: vk::CommandBuffer,
    pub(crate) transfer: Option<TransferCommands>,
    pub(crate) ownership: Option<OwnershipTransfer>,
    pub(crate) staging: HostBuffer,
    pub(crate) capacity: usize,
    pub(crate) cursor: usize,
    pub(crate) terrain_owner: Option<TerrainId>,
    pub(crate) serial: u64,
    pub(crate) oversized: bool,
    pub(crate) recording: bool,
    pub(crate) fence: Option<vk::Fence>,
}

fn begin_upload_commands(
    device: &ash::Device,
    family: u32,
) -> Result<(vk::CommandPool, vk::CommandBuffer), RenderError> {
    let pool_info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    // SAFETY: the family index was selected for this device and the pool is used by one batch.
    let command_pool = unsafe { device.create_command_pool(&pool_info, None) }?;
    let result = (|| {
        let allocate_info = vk::CommandBufferAllocateInfo::default()
            .command_pool(command_pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: command pool belongs to this device and is not used elsewhere.
        let command_buffer = unsafe { device.allocate_command_buffers(&allocate_info) }?[0];
        let begin_info = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: command buffer was just allocated and is in the initial state.
        unsafe { device.begin_command_buffer(command_buffer, &begin_info) }?;
        Ok(command_buffer)
    })();
    match result {
        Ok(command_buffer) => Ok((command_pool, command_buffer)),
        Err(error) => {
            // SAFETY: failed initialization did not submit work from this pool.
            unsafe { device.destroy_command_pool(command_pool, None) };
            Err(error)
        }
    }
}

impl UploadBatch {
    pub(crate) fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        queues: UploadQueues,
        capacity: usize,
        oversized: bool,
        serial: u64,
    ) -> Result<Self, RenderError> {
        let staging = HostBuffer::new_empty(
            instance,
            device,
            physical_device,
            vk::BufferUsageFlags::TRANSFER_SRC,
            capacity,
        )?;
        let (command_pool, command_buffer) = begin_upload_commands(device, queues.graphics_family)?;
        // Дальше частично созданная пачка освобождается своим Drop.
        let mut batch = Self {
            arrays: Vec::new(),
            device: device.clone(),
            command_pool,
            command_buffer,
            transfer: None,
            ownership: queues.ownership(),
            staging,
            capacity,
            cursor: 0,
            terrain_owner: None,
            serial,
            oversized,
            recording: true,
            fence: None,
        };
        if let Some(ownership) = batch.ownership {
            let (command_pool, command_buffer) =
                begin_upload_commands(device, ownership.src_family)?;
            batch.transfer = Some(TransferCommands {
                command_pool,
                command_buffer,
                semaphore: vk::Semaphore::null(),
                recording: true,
                submitted: false,
            });
            // SAFETY: a default binary semaphore is unsignaled and owned by this batch.
            let semaphore =
                unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }?;
            if let Some(transfer) = batch.transfer.as_mut() {
                transfer.semaphore = semaphore;
            }
        }
        Ok(batch)
    }

    /// Command buffer для копий из staging: transfer-часть или graphics без отдельной очереди.
    fn copy_command_buffer(&self) -> vk::CommandBuffer {
        self.transfer
            .as_ref()
            .map_or(self.command_buffer, |transfer| transfer.command_buffer)
    }

    /// `tree` — буфер данных ветра и его размер; в staging они лежат сразу за вершинами.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_mesh_copies(
        &self,
        vertex_buffer: &DeviceBuffer,
        index_buffer: &DeviceBuffer,
        layout: MeshUploadLayout,
        vertex_size: usize,
        index_size: usize,
        skinned: bool,
        tree: Option<(&DeviceBuffer, usize)>,
    ) {
        let copy_buffer = self.copy_command_buffer();
        let vertex_regions = [vk::BufferCopy2::default()
            .src_offset(layout.vertex_offset as vk::DeviceSize)
            .dst_offset(0)
            .size(vertex_size as vk::DeviceSize)];
        let vertex_copy = vk::CopyBufferInfo2::default()
            .src_buffer(self.staging.buffer)
            .dst_buffer(vertex_buffer.buffer)
            .regions(&vertex_regions);
        // SAFETY: source and destination ranges were allocated for these exact byte counts.
        unsafe { self.device.cmd_copy_buffer2(copy_buffer, &vertex_copy) };
        let index_regions = [vk::BufferCopy2::default()
            .src_offset(layout.index_offset as vk::DeviceSize)
            .dst_offset(0)
            .size(index_size as vk::DeviceSize)];
        let index_copy = vk::CopyBufferInfo2::default()
            .src_buffer(self.staging.buffer)
            .dst_buffer(index_buffer.buffer)
            .regions(&index_regions);
        // SAFETY: source and destination ranges were allocated for these exact byte counts.
        unsafe { self.device.cmd_copy_buffer2(copy_buffer, &index_copy) };
        let barriers = mesh_upload_barriers(
            vertex_buffer.buffer,
            vertex_size,
            index_buffer.buffer,
            index_size,
            skinned,
        );
        let tree_barrier = tree.map(|(buffer, size)| {
            let regions = [vk::BufferCopy2::default()
                .src_offset((layout.vertex_offset + vertex_size) as vk::DeviceSize)
                .dst_offset(0)
                .size(size as vk::DeviceSize)];
            let copy = vk::CopyBufferInfo2::default()
                .src_buffer(self.staging.buffer)
                .dst_buffer(buffer.buffer)
                .regions(&regions);
            // SAFETY: source and destination ranges were allocated for these exact byte counts.
            unsafe { self.device.cmd_copy_buffer2(copy_buffer, &copy) };
            // Второй вершинный поток читает та же стадия, что и вершины.
            barriers[0]
                .buffer(buffer.buffer)
                .size(size as vk::DeviceSize)
        });
        let mut releases = Vec::with_capacity(3);
        let mut acquires = Vec::with_capacity(3);
        for barrier in barriers.into_iter().chain(tree_barrier) {
            let (release, acquire) = split_buffer_barrier(barrier, self.ownership);
            releases.extend(release);
            acquires.push(acquire);
        }
        if !releases.is_empty() {
            let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&releases);
            // SAFETY: release barriers hand the copied ranges from the transfer family to graphics.
            unsafe { self.device.cmd_pipeline_barrier2(copy_buffer, &dependency) };
        }
        let dependency = vk::DependencyInfo::default().buffer_memory_barriers(&acquires);
        // SAFETY: barriers make each copy visible to its subsequent vertex/index/skinning access.
        unsafe {
            self.device
                .cmd_pipeline_barrier2(self.command_buffer, &dependency)
        };
    }

    /// Копирует один уровень из staging по абсолютному смещению буфера.
    fn record_level_copy(
        &self,
        image: vk::Image,
        level: u32,
        layer: u32,
        buffer_offset: usize,
        extent: vk::Extent2D,
    ) {
        let region = [vk::BufferImageCopy::default()
            .buffer_offset(buffer_offset as vk::DeviceSize)
            .image_subresource(
                color_subresource_layers()
                    .mip_level(level)
                    .base_array_layer(layer),
            )
            .image_extent(vk::Extent3D {
                width: extent.width,
                height: extent.height,
                depth: 1,
            })];
        // SAFETY: the staging range holds exactly this level's texels or compressed blocks at an aligned offset.
        unsafe {
            self.device.cmd_copy_buffer_to_image(
                self.copy_command_buffer(),
                self.staging.buffer,
                image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &region,
            )
        };
    }

    pub(crate) fn record_image_upload(
        &self,
        image: vk::Image,
        width: u32,
        height: u32,
        mip_levels: u32,
        (plan, buffer_offset, layer): (MipUploadPlan, usize, u32),
        source: MipSource,
    ) {
        let copy_buffer = self.copy_command_buffer();
        let mut barriers = image_upload_barriers(image, mip_levels, source, self.ownership);
        barriers.before_copy.subresource_range.base_array_layer = layer;
        for barrier in barriers.release.iter_mut().chain(&mut barriers.acquire) {
            barrier.subresource_range.base_array_layer = layer;
        }
        pipeline_barrier(&self.device, copy_buffer, barriers.before_copy);

        let blit = match plan {
            MipUploadPlan::Copies(levels) => {
                for (level, offset, extent) in levels {
                    self.record_level_copy(image, level, layer, offset, extent);
                }
                false
            }
            MipUploadPlan::Blit => {
                self.record_level_copy(image, 0, 0, buffer_offset, vk::Extent2D { width, height });
                true
            }
        };
        if let Some(release) = barriers.release {
            pipeline_barrier(&self.device, copy_buffer, release);
        }
        if let Some(acquire) = barriers.acquire {
            pipeline_barrier(&self.device, self.command_buffer, acquire);
        }
        if blit {
            self.record_mip_blits(image, width, height, mip_levels);
        }
    }

    /// Строит уровни 1..N `Color` blit-ами в graphics queue и публикует цепочку шейдерам.
    fn record_mip_blits(&self, image: vk::Image, width: u32, height: u32, mip_levels: u32) {
        let mut source_extent = vk::Extent2D { width, height };
        for mip_level in 1..mip_levels {
            let source_range = color_mip_subresource_range(mip_level - 1, 1);
            pipeline_barrier(
                &self.device,
                self.command_buffer,
                texture_mip_source_barrier(image, source_range),
            );
            let destination_extent = mip_extent(width, height, mip_level);
            let region = [texture_mip_blit_region(
                mip_level - 1,
                source_extent,
                destination_extent,
            )];
            // SAFETY: adjacent mip levels are distinct, in bounds, and use the same blit-capable format.
            unsafe {
                self.device.cmd_blit_image(
                    self.command_buffer,
                    image,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                    image,
                    vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                    &region,
                    vk::Filter::LINEAR,
                )
            };
            pipeline_barrier(
                &self.device,
                self.command_buffer,
                texture_mip_shader_barrier(image, source_range),
            );
            source_extent = destination_extent;
        }
        pipeline_barrier(
            &self.device,
            self.command_buffer,
            texture_mip_destination_shader_barrier(
                image,
                color_mip_subresource_range(mip_levels - 1, 1),
            ),
        );
    }
}

impl Drop for UploadBatch {
    fn drop(&mut self) {
        if let Some(fence) = self.fence.take() {
            // SAFETY: submitted batches are dropped only after their fence signals or device idle.
            unsafe { self.device.destroy_fence(fence, None) };
        }
        if let Some(transfer) = self.transfer.take() {
            // SAFETY: the transfer part completed before the graphics fence or device idle;
            // null handles from a partially created batch are valid to destroy.
            unsafe {
                self.device.destroy_semaphore(transfer.semaphore, None);
                self.device
                    .destroy_command_pool(transfer.command_pool, None);
            }
        }
        // SAFETY: this batch is either not submitted or its fence has completed.
        unsafe { self.device.destroy_command_pool(self.command_pool, None) };
    }
}

pub(crate) fn overlay_vertex_bytes(vertices: &[OverlayVertex]) -> &[u8] {
    // SAFETY: OverlayVertex is repr(C) and consists only of f32 fields without padding.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast(), size_of_val(vertices)) }
}

pub(crate) fn vertex_bytes(vertices: &[Vertex]) -> &[u8] {
    // SAFETY: Vertex is repr(C) and consists only of f32 fields without padding.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast(), size_of_val(vertices)) }
}

pub(crate) fn tree_vertex_bytes(vertices: &[TreeVertex]) -> &[u8] {
    // SAFETY: TreeVertex is repr(C) and consists only of f32 fields without padding.
    unsafe { std::slice::from_raw_parts(vertices.as_ptr().cast(), size_of_val(vertices)) }
}

pub(crate) fn index_bytes(indices: &[u32]) -> &[u8] {
    // SAFETY: u32 has no padding and any initialized u32 slice is readable as bytes.
    unsafe { std::slice::from_raw_parts(indices.as_ptr().cast(), size_of_val(indices)) }
}

#[test]
fn terrain_editor_retries_only_sealed_page_submissions_and_propagates_device_loss() {
    for code in [
        vk::Result::ERROR_OUT_OF_HOST_MEMORY,
        vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
    ] {
        let error = RenderError::Vulkan(code);
        assert!(retry_page_submission(true, &error));
        assert!(!retry_page_submission(false, &error));
    }
    assert!(!retry_page_submission(
        true,
        &RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST)
    ));
}
