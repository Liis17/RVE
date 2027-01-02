//! Кадр: подготовка данных, отправка командного буфера и present.

use crate::*;

mod viewports;
mod window;

/// Маска одного вида на один вызов. В ShadowPass всегда остаётся полный список.
pub(crate) struct ShadowOnlyDraws {
    viewport: Option<ViewportId>,
    first: usize,
    parts: std::sync::Arc<[usize]>,
}

impl ShadowOnlyDraws {
    fn for_view(&self, viewport: Option<ViewportId>) -> Option<&Self> {
        (self.viewport == viewport).then_some(self)
    }

    pub(crate) fn contains(&self, index: usize) -> bool {
        index
            .checked_sub(self.first)
            .is_some_and(|part| self.parts.contains(&part))
    }
}

impl Renderer {
    /// Для следующего вызова render_frame* оставляет части одной модели только в тенях.
    /// Индексы частей отсчитываются от first в Frame::draws. None выбирает окно,
    /// Some — конкретный viewport. Повторный вызов до кадра заменяет предыдущую маску.
    pub fn set_shadow_only_draws(
        &mut self,
        viewport: Option<ViewportId>,
        first: usize,
        parts: std::sync::Arc<[usize]>,
    ) {
        self.shadow_only = Some(ShadowOnlyDraws {
            viewport,
            first,
            parts,
        });
    }

    /// Очищает offscreen-таргет, рисует меши и масштабирует результат в swapchain.
    pub fn render_frame(&mut self, frame: &Frame<'_>) -> Result<FrameStatus, RenderError> {
        self.render_frame_with_outcome(frame)
            .map(|outcome| outcome.status)
    }

    /// Рисует сцены в их viewport targets и UI прямо в swapchain image.
    ///
    /// `clear` очищает окно перед UI и задаётся в значениях формата swapchain. `Frame::overlay`
    /// здесь не используется. Каждый viewport может встречаться в `scenes` один раз, и
    /// `UiImage::Viewport` может ссылаться только на них; примитивы viewport нулевого размера
    /// пропускаются вместе с его scene pass. GPU-время измеряет только первую нарисованную сцену.
    pub fn render_frame_with_ui(
        &mut self,
        scenes: &[(ViewportId, &Frame<'_>)],
        ui: &[UiPrimitive<'_>],
        clear: [f32; 4],
    ) -> Result<FrameStatus, RenderError> {
        self.render_frame_with_ui_outcome(scenes, ui, clear)
            .map(|outcome| outcome.status)
    }

    /// Сопоставляет вызовы вида с наборами текстур; вид не может ссылаться на viewport.
    pub(crate) fn ui_texture_draws(
        &self,
        draws: &[UiDraw],
    ) -> Result<Vec<(UiDraw, vk::DescriptorSet, bool)>, RenderError> {
        draws
            .iter()
            .map(|draw| {
                let UiImage::Texture(texture) = draw.image else {
                    return Err(RenderError::InvalidState("UI вида ссылается на viewport"));
                };
                Ok((*draw, self.ui_texture(texture)?.set, false))
            })
            .collect()
    }

    pub(crate) fn ui_texture(&self, texture: UiTextureId) -> Result<&UiTexture, RenderError> {
        self.ui_textures
            .get(texture.0)
            .and_then(Option::as_ref)
            .ok_or_else(|| {
                RenderError::InvalidTexture("UiTextureId не принадлежит renderer".to_owned())
            })
    }

    pub(crate) fn validate_ui_images(
        &self,
        packed: &PackedUi,
        scenes: &[(ViewportId, &Frame<'_>)],
    ) -> Result<(), RenderError> {
        for draw in &packed.draws {
            match draw.image {
                UiImage::Texture(texture) => {
                    self.ui_texture(texture)?;
                }
                UiImage::Viewport(viewport)
                    if !scenes.iter().any(|(scene, _)| *scene == viewport) =>
                {
                    return Err(RenderError::InvalidTexture(
                        "UI ссылается на viewport, который не рисуется в этом кадре".to_owned(),
                    ));
                }
                UiImage::Viewport(_) => {}
            }
        }
        Ok(())
    }

    pub(crate) fn miss_all_temporal_views(&mut self) {
        self.screen_temporal.state.missed();
        for viewport in self.viewports.iter_mut().flatten() {
            viewport.temporal.state.missed();
        }
    }

    pub(crate) fn miss_unlisted_viewports(&mut self, scenes: &[(ViewportId, &Frame<'_>)]) {
        for (index, viewport) in self.viewports.iter_mut().enumerate() {
            if let Some(viewport) = viewport
                && !scenes.iter().any(|(listed, _)| listed.0 == index)
            {
                viewport.temporal.state.missed();
            }
        }
    }

    pub(crate) fn commit_temporal_submissions(&mut self, submissions: &[TemporalSubmission]) {
        for submission in submissions {
            let temporal = match submission.view {
                TemporalViewId::Screen => &mut self.screen_temporal,
                TemporalViewId::Viewport(viewport) => {
                    let Some(Some(viewport)) = self.viewports.get_mut(viewport.0) else {
                        continue;
                    };
                    &mut viewport.temporal
                }
            };
            temporal.state.submitted(submission.plan);
            temporal.ssr.submitted();
            temporal.foliage.submitted(submission.foliage);
            temporal.last_submitted_at = Some(submission.submitted_at);
            temporal.exposure.submitted(submission.exposure);
            if let (Some(history), Some(layouts)) = (&mut temporal.history, submission.layouts) {
                history.layouts = layouts;
            }
        }
    }

    pub(crate) fn miss_temporal_submissions(&mut self, submissions: &[TemporalSubmission]) {
        for submission in submissions {
            let temporal = match submission.view {
                TemporalViewId::Screen => Some(&mut self.screen_temporal),
                TemporalViewId::Viewport(viewport) => self
                    .viewports
                    .get_mut(viewport.0)
                    .and_then(Option::as_mut)
                    .map(|viewport| &mut viewport.temporal),
            };
            if let Some(temporal) = temporal {
                temporal.state.missed();
                #[cfg(windows)]
                if submission.fsr_used {
                    if let Some(fsr) = temporal.fsr.take() {
                        self.retired.retire(RetiredResource::FsrView(fsr), 0);
                    }
                    temporal.fsr_attempted = false;
                    temporal.fsr_error = None;
                }
                #[cfg(all(windows, feature = "dlss"))]
                if submission.dlss_used {
                    if let Some(dlss) = temporal.dlss.take() {
                        self.retired.retire(RetiredResource::DlssView(dlss), 0);
                    }
                    temporal.dlss_attempted = false;
                    temporal.dlss_error = None;
                }
            }
        }
    }

    /// Отправляет записанный command buffer текущего слота и показывает изображение.
    ///
    /// `wait_stage` — стадия первого обращения к swapchain image в этом command buffer.
    pub(crate) fn submit_and_present(
        &mut self,
        acquired: AcquiredFrameSubmission<'_>,
    ) -> Result<FrameOutcome, SubmitAndPresentError> {
        let AcquiredFrameSubmission {
            device,
            swapchain_loader,
            queue,
            frame_slot,
            fence,
            image_available,
            command_buffer,
            swapchain_handle,
            render_finished,
            image_index,
            acquire_suboptimal,
            wait_stage,
            timestamps_written,
            timings,
            temporal_submissions,
            capture_submissions,
            terrain_ids,
            shadow_layout,
            local_shadow_layout,
            skin,
            present_id,
        } = acquired;
        let submit_started = Instant::now();
        let present_fence = if self.capabilities.present_fence {
            let mut reserved = self.present_fences.reserve();
            if reserved.is_none() {
                if let Err(error) = self.poll_swapchain_retirement() {
                    self.fail_capture_submissions(
                        &capture_submissions,
                        "present fence polling failed before viewport capture",
                    );
                    return Err(SubmitAndPresentError::BeforeSubmit(error));
                }
                reserved = self.present_fences.reserve();
            }
            if reserved.is_none() {
                let Some(generation) = self.present_fences.oldest_pending_generation() else {
                    self.fail_capture_submissions(
                        &capture_submissions,
                        "present fence wait failed before viewport capture",
                    );
                    return Err(SubmitAndPresentError::BeforeSubmit(
                        RenderError::InvalidState("нет ожидающего present fence для освобождения"),
                    ));
                };
                if let Err(error) = self.wait_present_fences_for_generation(device, generation) {
                    self.fail_capture_submissions(
                        &capture_submissions,
                        "present fence wait failed before viewport capture",
                    );
                    return Err(SubmitAndPresentError::BeforeSubmit(error));
                }
                reserved = self.present_fences.reserve();
            }
            match reserved {
                Some(fence) => Some(fence),
                None => {
                    self.fail_capture_submissions(
                        &capture_submissions,
                        "frame submission failed before viewport capture",
                    );
                    return Err(SubmitAndPresentError::BeforeSubmit(
                        RenderError::InvalidState(
                            "present fence pool исчерпан без ожидающих fence",
                        ),
                    ));
                }
            }
        } else {
            None
        };
        if let Some(present_fence) = present_fence
            // SAFETY: reserve returns only a new or completed fence, never one used by an in-flight present.
            && let Err(error) = unsafe { device.reset_fences(&[present_fence]) }
        {
            let finished = self.present_fences.finish(
                PresentResultDisposition::NotEnqueued,
                self.swapchain_generation,
            );
            debug_assert!(finished);
            self.fail_capture_submissions(
                &capture_submissions,
                "frame submission failed before viewport capture",
            );
            return Err(SubmitAndPresentError::BeforeSubmit(RenderError::Vulkan(
                error,
            )));
        }
        // Fence сбрасывается только после успешного acquire и полной записи command buffer.
        // SAFETY: эта точка — непосредственно перед submit, которому принадлежит fence.
        if let Err(error) = unsafe { device.reset_fences(&[fence]) } {
            if present_fence.is_some() {
                let finished = self.present_fences.finish(
                    PresentResultDisposition::NotEnqueued,
                    self.swapchain_generation,
                );
                debug_assert!(finished);
            }
            self.fail_capture_submissions(
                &capture_submissions,
                "frame submission failed before viewport capture",
            );
            return Err(SubmitAndPresentError::BeforeSubmit(RenderError::Vulkan(
                error,
            )));
        }

        let wait_infos = [vk::SemaphoreSubmitInfo::default()
            .semaphore(image_available)
            .stage_mask(wait_stage)
            .device_index(0)];
        let command_infos = [vk::CommandBufferSubmitInfo::default()
            .command_buffer(command_buffer)
            .device_mask(0)];
        let signal_infos = [vk::SemaphoreSubmitInfo::default()
            .semaphore(render_finished)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .device_index(0)];
        let mut latency_submission =
            vk::LatencySubmissionPresentIdNV::default().present_id(present_id);
        let mut submit_info = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&wait_infos)
            .command_buffer_infos(&command_infos)
            .signal_semaphore_infos(&signal_infos);
        if present_id != 0 {
            submit_info = submit_info.push_next(&mut latency_submission);
        }
        let submit_info = [submit_info];
        // SAFETY: command buffer, semaphores and fence are owned by this renderer and are synchronized per frame/image.
        if let Err(error) = unsafe { device.queue_submit2(queue, &submit_info, fence) } {
            if present_fence.is_some() {
                let finished = self.present_fences.finish(
                    PresentResultDisposition::NotEnqueued,
                    self.swapchain_generation,
                );
                debug_assert!(finished);
            }
            self.fail_capture_submissions(
                &capture_submissions,
                "frame submission failed before viewport capture",
            );
            return Err(SubmitAndPresentError::BeforeSubmit(RenderError::Vulkan(
                error,
            )));
        }
        self.commit_capture_submissions(capture_submissions);
        timings.submit = submit_started.elapsed();
        if present_id != 0 {
            self.present_ids.submitted(present_id);
            self.latency_marker(present_id, vk::LatencyMarkerNV::RENDERSUBMIT_END);
        }
        self.record_frame_submission(frame_slot);
        for terrain_id in terrain_ids {
            if let Some(terrain) = self
                .terrains
                .resources
                .get_mut(terrain_id.0)
                .and_then(Option::as_mut)
                && terrain.last_read_frame_serial != self.submission_generation
            {
                terrain.commit_terrain_cut();
                terrain.last_read_frame_serial = self.submission_generation;
            }
        }
        self.commit_skin(skin);
        let projector_fills = std::mem::take(&mut self.projector_fills);
        self.projector_slots.finish_fill(&projector_fills);
        self.shadow_layout = shadow_layout;
        self.local_shadow_layout = local_shadow_layout;
        self.commit_temporal_submissions(temporal_submissions);
        // Результаты timestamp читаются после следующего ожидания fence этого слота.
        self.frames[frame_slot].timestamps_pending = timestamps_written;

        let wait_semaphores = [render_finished];
        let swapchains = [swapchain_handle];
        let image_indices = [image_index as u32];
        let present_ids = [present_id];
        let present_fence_handles = [present_fence.unwrap_or(vk::Fence::null())];
        let mut present_id_info = vk::PresentIdKHR::default().present_ids(&present_ids);
        let mut present_fence_info = present_fence
            .map(|_| vk::SwapchainPresentFenceInfoEXT::default().fences(&present_fence_handles));
        let mut present_info = vk::PresentInfoKHR::default()
            .wait_semaphores(&wait_semaphores)
            .swapchains(&swapchains)
            .image_indices(&image_indices);
        if present_id != 0 {
            present_info = present_info.push_next(&mut present_id_info);
        }
        if let Some(present_fence_info) = present_fence_info.as_mut() {
            present_info = present_info.push_next(present_fence_info);
        }
        self.latency_marker(present_id, vk::LatencyMarkerNV::PRESENT_START);
        // SAFETY: present waits on the semaphore signaled by the preceding queue submission.
        let present_started = Instant::now();
        let present_result = unsafe { swapchain_loader.queue_present(queue, &present_info) };
        self.latency_marker(present_id, vk::LatencyMarkerNV::PRESENT_END);
        timings.present = present_started.elapsed();
        self.frame_slot = (self.frame_slot + 1) % self.frames.len();
        if present_fence.is_some()
            && !self.present_fences.finish(
                classify_present_result(present_result),
                self.swapchain_generation,
            )
        {
            return Err(SubmitAndPresentError::AfterSubmit(
                RenderError::InvalidState("present fence не был зарезервирован"),
            ));
        }
        match present_result {
            Ok(present_suboptimal) => {
                self.retired_swapchains.presented(self.swapchain_generation);
                if acquire_suboptimal || present_suboptimal {
                    self.swapchain_dirty = true;
                }
                Ok(FrameOutcome {
                    status: FrameStatus::Presented,
                    submitted: true,
                })
            }
            Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => {
                self.swapchain_dirty = true;
                Ok(FrameOutcome {
                    status: FrameStatus::Skipped,
                    submitted: true,
                })
            }
            Err(error) => {
                self.swapchain_dirty = true;
                Err(SubmitAndPresentError::AfterSubmit(RenderError::Vulkan(
                    error,
                )))
            }
        }
    }

    pub(crate) fn abandon_acquired_frame(
        &mut self,
        frame_slot: usize,
        device: &ash::Device,
        queue: vk::Queue,
        image_available: vk::Semaphore,
    ) {
        self.swapchain_dirty = true;
        if let Some(frame) = self.frames.get_mut(frame_slot) {
            frame.target = None;
            for viewport in self.viewports.iter_mut().flatten() {
                if let Some(target) = viewport.targets.get_mut(frame_slot) {
                    target.take();
                }
            }
        } else {
            self.frame_slots_lost = true;
            return;
        }

        let fence = self.frames[frame_slot].fence;
        let reset = unsafe { device.reset_fences(&[fence]) };
        if reset.is_ok() {
            let wait_infos = [vk::SemaphoreSubmitInfo::default()
                .semaphore(image_available)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .device_index(0)];
            let submit_info = [vk::SubmitInfo2::default().wait_semaphore_infos(&wait_infos)];
            // SAFETY: the empty submit consumes the semaphore signaled by acquire and re-signals the slot fence.
            if unsafe { device.queue_submit2(queue, &submit_info, fence) }.is_ok() {
                self.record_frame_submission(frame_slot);
                self.frame_slot = (frame_slot + 1) % self.frames.len();
                return;
            }
        }

        // SAFETY: the old synchronization objects may have uncertain state after a failed recovery submit.
        let _ = unsafe { device.device_wait_idle() };
        let fence_info = vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED);
        // SAFETY: this new fence starts signaled and is not referenced by any submission.
        let new_fence = match unsafe { device.create_fence(&fence_info, None) } {
            Ok(fence) => fence,
            Err(_) => {
                self.frame_slots_lost = true;
                return;
            }
        };
        // SAFETY: a default create info is valid for a new binary semaphore.
        let new_image_available =
            match unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) } {
                Ok(semaphore) => semaphore,
                Err(_) => {
                    // SAFETY: new_fence was created above and has not been submitted.
                    unsafe { device.destroy_fence(new_fence, None) };
                    self.frame_slots_lost = true;
                    return;
                }
            };

        let frame = &mut self.frames[frame_slot];
        let old_fence = std::mem::replace(&mut frame.fence, new_fence);
        let old_image_available =
            std::mem::replace(&mut frame.image_available, new_image_available);
        // SAFETY: device_wait_idle was attempted before replacing and destroying these objects.
        unsafe {
            device.destroy_fence(old_fence, None);
            device.destroy_semaphore(old_image_available, None);
        }
        self.frame_slot = (frame_slot + 1) % self.frames.len();
    }

    pub(crate) fn record_frame_submission(&mut self, frame_slot: usize) {
        self.submission_generation = self.submission_generation.saturating_add(1);
        self.frames[frame_slot].submission_generation = self.submission_generation;
    }

    pub(crate) fn complete_frame_slot(&mut self, frame_slot: usize) {
        self.decals.slots[frame_slot].clear();
        let frame = &mut self.frames[frame_slot];
        frame.completed_generation = frame.submission_generation;
        let safe_generation = self
            .frames
            .iter()
            .map(|frame| frame.completed_generation)
            .min()
            .unwrap_or(0);
        self.completed_frame_generation = self.completed_frame_generation.max(safe_generation);
        for terrain in self.terrains.resources.iter_mut().flatten() {
            terrain.slots.reclaim(
                self.completed_frame_generation,
                self.completed_upload_serial,
            );
        }
    }
}

pub(crate) enum SubmitAndPresentError {
    BeforeSubmit(RenderError),
    AfterSubmit(RenderError),
}

pub(crate) struct AcquiredFrameSubmission<'a> {
    pub(crate) device: &'a ash::Device,
    pub(crate) swapchain_loader: &'a ash::khr::swapchain::Device,
    pub(crate) queue: vk::Queue,
    pub(crate) frame_slot: usize,
    pub(crate) fence: vk::Fence,
    pub(crate) image_available: vk::Semaphore,
    pub(crate) command_buffer: vk::CommandBuffer,
    pub(crate) swapchain_handle: vk::SwapchainKHR,
    pub(crate) render_finished: vk::Semaphore,
    pub(crate) image_index: usize,
    pub(crate) acquire_suboptimal: bool,
    pub(crate) wait_stage: vk::PipelineStageFlags2,
    pub(crate) timestamps_written: bool,
    pub(crate) timings: &'a mut RenderCpuTimings,
    pub(crate) temporal_submissions: &'a [TemporalSubmission],
    pub(crate) capture_submissions: Vec<CaptureSubmission>,
    pub(crate) terrain_ids: Vec<TerrainId>,
    pub(crate) shadow_layout: vk::ImageLayout,
    pub(crate) local_shadow_layout: vk::ImageLayout,
    /// План skinning вызова; состояние кольца фиксируется после отправки.
    pub(crate) skin: Option<&'a skin::SkinPlan>,
    /// Present id кадра Reflex; 0, если кадр без Reflex.
    pub(crate) present_id: u64,
}

/// Результат попытки показать кадр.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameStatus {
    Presented,
    Skipped,
}

/// Presentation status and whether this render attempt reached a successful queue submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameOutcome {
    pub status: FrameStatus,
    /// True after `vkQueueSubmit2` succeeds, including a later out-of-date present.
    pub submitted: bool,
}

pub(crate) struct PreparedFrame {
    pub(crate) uniforms: [u8; FRAME_UNIFORMS_SIZE],
    pub(crate) light_bytes: Vec<u8>,
    pub(crate) local_shadow_spheres: Vec<([f32; 3], f32)>,
    pub(crate) local_shadow_matrices: Vec<[[f32; 4]; 4]>,
    pub(crate) cluster_bounds: Vec<ClusterBounds>,
}

#[cfg(test)]
pub(crate) fn prepare_frame(
    frame: &Frame<'_>,
    render_extent: vk::Extent2D,
) -> Result<PreparedFrame, RenderError> {
    prepare_frame_with_temporal(frame, render_extent, None, None, &ProjectorSlots::default())
}

pub(crate) fn prepare_frame_with_temporal(
    frame: &Frame<'_>,
    render_extent: vk::Extent2D,
    temporal: Option<TemporalPlan>,
    previous_wind: Option<(Wind, f64)>,
    projectors: &ProjectorSlots,
) -> Result<PreparedFrame, RenderError> {
    fog::validate_fog_volumes(frame.fog_volumes)?;
    let shadow_requests = index_local_light_shadows(frame.lights, frame.local_light_shadows)?;
    let culling_padding = temporal.map_or([0.0; 2], |plan| {
        [plan.jitter_ndc[0].abs(), plan.jitter_ndc[1].abs()]
    });
    let lights =
        select_local_light_entries(frame.camera, frame.lights, culling_padding, projectors)?;
    let (depth_range, cluster_bounds) = match camera_cluster_bounds(frame.camera.projection) {
        Ok(bounds) => bounds,
        // Unlit frames also support clip-space cameras, such as sandbox's triangle.
        Err(_) if lights.is_empty() => (
            clusters::DepthRange {
                near: 1.0,
                far: 2.0,
            },
            vec![ClusterBounds::default(); CLUSTER_COUNT],
        ),
        Err(error) => return Err(error),
    };
    let shadow_plan = select_local_shadow_slots(&lights, &shadow_requests, frame.camera.position);
    let uniforms = frame_uniform_bytes_with_count(
        frame,
        lights.len(),
        depth_range,
        render_extent,
        temporal,
        previous_wind,
    )?;
    let light_bytes = local_light_bytes_for_selected(
        &lights,
        &shadow_plan.assignments,
        frame.camera.view,
        projectors,
    )?;
    let mut local_shadow_spheres = vec![([0.; 3], 0.); shadow_plan.matrices.len()];
    for (light, slot) in lights.iter().zip(&shadow_plan.assignments) {
        if let Some(slot) = slot {
            let (position, range) = match light.light {
                LocalLight::Point {
                    position, range, ..
                }
                | LocalLight::Spot {
                    position, range, ..
                } => (position, range),
            };
            let count = if slot.kind == LocalShadowKind::Point {
                6
            } else {
                1
            };
            local_shadow_spheres[slot.layer_base as usize..slot.layer_base as usize + count]
                .fill((position, range));
        }
    }
    Ok(PreparedFrame {
        local_shadow_spheres,
        uniforms,
        light_bytes,
        local_shadow_matrices: shadow_plan.matrices,
        cluster_bounds,
    })
}

#[cfg(test)]
pub(crate) fn frame_uniform_bytes(
    frame: &Frame<'_>,
) -> Result<[u8; FRAME_UNIFORMS_SIZE], RenderError> {
    prepare_frame(
        frame,
        vk::Extent2D {
            width: 1,
            height: 1,
        },
    )
    .map(|prepared| prepared.uniforms)
}

/// Фазы пяти волн ряби `water_ripple_normal` в точке отсчёта вида: рябь неподвижна в мире.
pub(crate) fn ripple_origin_phases(origin: ViewOrigin) -> [f32; 5] {
    const WAVES: [([f32; 3], f32); 5] = [
        ([0.94, 0.26, 0.22], 22.0),
        ([-0.27, 0.81, 0.52], 34.0),
        ([0.58, -0.76, 0.29], 52.0),
        ([-0.81, -0.16, 0.56], 78.0),
        ([0.10, 0.58, -0.81], 114.0),
    ];
    let origin = origin.to_meters();
    WAVES.map(|(direction, wave_number)| {
        let phase: f64 = (0..3)
            .map(|axis| f64::from(direction[axis] * wave_number) * origin[axis])
            .sum();
        phase.rem_euclid(std::f64::consts::TAU) as f32
    })
}

pub(crate) fn frame_uniform_bytes_with_count(
    frame: &Frame<'_>,
    local_light_count: usize,
    depth_range: DepthRange,
    render_extent: vk::Extent2D,
    temporal: Option<TemporalPlan>,
    previous_wind: Option<(Wind, f64)>,
) -> Result<[u8; FRAME_UNIFORMS_SIZE], RenderError> {
    validate_view_settings(frame.view)?;
    if !frame
        .camera
        .view
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        || !frame
            .camera
            .projection
            .iter()
            .flatten()
            .all(|value| value.is_finite())
        || !frame.camera.position.into_iter().all(f32::is_finite)
    {
        return Err(RenderError::InvalidConfig(
            "camera matrices and position must be finite",
        ));
    }
    if let Some(environment) = frame.environment {
        validate_frame_environment(environment)?;
    }
    let light = frame.light;
    let [x, y, z] = light.direction;
    let length_squared = x * x + y * y + z * z;
    if !length_squared.is_finite() || length_squared == 0.0 {
        return Err(RenderError::InvalidConfig(
            "направление света должно быть конечным и ненулевым",
        ));
    }
    if frame.shadow_cascades.len() > SHADOW_CASCADE_COUNT {
        return Err(RenderError::InvalidConfig(
            "число shadow cascades должно быть не больше четырёх",
        ));
    }
    if frame
        .shadow_cascades
        .iter()
        .any(|matrix| !matrix.iter().flatten().all(|value| value.is_finite()))
    {
        return Err(RenderError::InvalidConfig(
            "матрицы shadow cascades должны быть конечными",
        ));
    }

    let view_projection = multiply_4x4(frame.camera.projection, frame.camera.view);
    let inverse_view_projection = environment::inverse4x4(view_projection).ok_or(
        RenderError::InvalidConfig("camera view-projection matrix must be invertible"),
    )?;
    let mut values = [0.0; FRAME_UNIFORMS_SIZE / size_of::<f32>()];
    values[..16].copy_from_slice(view_projection.as_flattened());
    values[16..32].copy_from_slice(inverse_view_projection.as_flattened());
    for cascade in 0..SHADOW_CASCADE_COUNT {
        let start = 32 + cascade * 16;
        let matrix = frame
            .shadow_cascades
            .get(cascade)
            .unwrap_or(&IDENTITY_MATRIX);
        values[start..start + 16].copy_from_slice(matrix.as_flattened());
    }
    values[96..100].copy_from_slice(&[x, y, z, 0.0]);
    values[100..104].copy_from_slice(&[light.color[0], light.color[1], light.color[2], 0.0]);
    values[104..108].copy_from_slice(&[light.ambient[0], light.ambient[1], light.ambient[2], 0.0]);
    values[108..112].copy_from_slice(&[
        if frame.shadow_cascades.is_empty() {
            0.0
        } else {
            1.0
        },
        1.0 / SHADOW_MAP_RESOLUTION as f32,
        frame.shadow_cascades.len() as f32,
        0.0,
    ]);
    // Пользовательские шейдеры читают камеру в мировых координатах, встроенные — глаз вида
    // в local_light_params.yzw.
    let origin = frame.origin.to_meters();
    let eye = frame.camera.position;
    let camera: [f32; 3] = std::array::from_fn(|axis| (origin[axis] + f64::from(eye[axis])) as f32);
    values[112..115].copy_from_slice(&camera);
    let (rotation, intensity, skybox, present) =
        frame
            .environment
            .map_or((IDENTITY_MATRIX, 0.0, 0.0, 0.0), |environment| {
                let [[a, b, c], [d, e, f], [g, h, i]] = environment.rotation;
                (
                    [
                        [a, b, c, 0.0],
                        [d, e, f, 0.0],
                        [g, h, i, 0.0],
                        [0.0, 0.0, 0.0, 1.0],
                    ],
                    environment.intensity,
                    if environment.skybox { 1.0 } else { 0.0 },
                    1.0,
                )
            });
    values[116..132].copy_from_slice(rotation.as_flattened());
    values[132..136].copy_from_slice(&[intensity, skybox, present, 0.0]);
    values[136..140].copy_from_slice(&[local_light_count as f32, eye[0], eye[1], eye[2]]);
    values[140..156].copy_from_slice(frame.camera.view.as_flattened());
    values[156..160].copy_from_slice(&[
        depth_range.near,
        depth_range.far,
        render_extent.width.max(1) as f32,
        render_extent.height.max(1) as f32,
    ]);
    let previous_view_projection = temporal
        .map(|plan| plan.previous_view_projection)
        .unwrap_or(view_projection);
    values[160..176].copy_from_slice(previous_view_projection.as_flattened());
    let [jitter_x, jitter_y, lod_bias] = temporal.map_or([0.0; 3], |plan| {
        [plan.jitter_ndc[0], plan.jitter_ndc[1], plan.lod_bias]
    });
    values[176..180].copy_from_slice(&[
        jitter_x,
        jitter_y,
        lod_bias,
        frame.debug_view.code() as f32,
    ]);
    // All ripple frequencies take an integer number of cycles per period. Wrap as f64 to
    // keep subframe phase precision in long-running games and preserve the existing UBO prefix.
    const RIPPLE_PERIOD_SECONDS: f64 = 128.0;
    if frame.scene_time.is_finite() && frame.scene_time > 0.0 {
        values[180] = (frame.scene_time.rem_euclid(RIPPLE_PERIOD_SECONDS)
            * (std::f64::consts::TAU / RIPPLE_PERIOD_SECONDS)) as f32;
    }
    values[181] = tree::origin_phase(frame.origin);
    // Ветер деревьев. Без прошлого кадра вида он равен текущему, и скорость от ветра нулевая.
    let wind = tree::wind_uniform(frame.wind, frame.scene_time, frame.origin);
    values[184..192].copy_from_slice(&wind);
    values[192..200].copy_from_slice(&previous_wind.map_or(wind, |(wind, time)| {
        tree::wind_uniform(wind, time, frame.origin)
    }));
    values[200..203].copy_from_slice(&origin.map(|meters| meters as f32));
    values[203..208].copy_from_slice(&ripple_origin_phases(frame.origin));
    Ok(float_bytes(&values))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_person_mask_is_local_to_one_view_and_preserves_shadow_casters() {
        let game = Some(ViewportId(1));
        let mut pending = Some(ShadowOnlyDraws {
            viewport: game,
            first: 1,
            parts: [0, 2].into(),
        });
        let mask = pending.take().unwrap();
        assert!(mask.for_view(None).is_none());
        assert!(mask.for_view(Some(ViewportId(0))).is_none());
        let draws = [0, 1, 2, 3, 4].map(|index| DrawCommand {
            layer: 0,
            is_static: false,
            wetness: None,
            ripple_strength: None,
            mesh: MeshId(index),
            material: None,
            model: IDENTITY_MATRIX,
            position: None,
            previous_model: None,
            mesh_lod: 0,
            lod_level: 0,
            casts_shadow: true,
            skin: None,
        });
        for view in [mask.for_view(game), pending.take().as_ref()] {
            let main: Vec<_> = (0..draws.len())
                .filter(|&i| !view.is_some_and(|mask| mask.contains(i)))
                .collect();
            if view.is_some() {
                assert_eq!(main, [0, 2, 4]);
            } else {
                assert_eq!(main, [0, 1, 2, 3, 4]);
            }
            let casters: Vec<_> = shadow_casters(&draws, |_| AlphaMode::Opaque)
                .map(|(index, _)| index)
                .collect();
            assert_eq!(casters, [0, 1, 2, 3, 4]);
        }
    }
}
