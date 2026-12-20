//! Swapchain: формат поверхности, present mode, размер, получение изображения и пересоздание.

use crate::*;

impl Renderer {
    pub(crate) fn poll_swapchain_retirement(&mut self) -> Result<(), RenderError> {
        if !self.capabilities.present_fence {
            return Ok(());
        }
        let device = self.device()?.clone();
        let completed_presents = self.present_fences.poll(|fence| {
            // SAFETY: this renderer owns the fence and only queries its status on its render thread.
            unsafe { device.get_fence_status(fence) }
        })?;
        for (_, generation) in completed_presents {
            self.retired_swapchains.present_fence_completed(generation);
        }

        let mut completed_slots = Vec::new();
        for (slot, frame) in self.frames.iter().enumerate() {
            // SAFETY: fence status queries are read-only and each frame fence belongs to this device.
            if unsafe { device.get_fence_status(frame.fence) }? {
                completed_slots.push((slot, frame.submission_generation));
            }
        }
        for (slot, generation) in completed_slots {
            self.retired_swapchains.slot_completed(slot, generation);
        }
        Ok(())
    }

    pub(crate) fn wait_present_fences_for_generation(
        &mut self,
        device: &ash::Device,
        generation: u64,
    ) -> Result<(), RenderError> {
        let fences = self.present_fences.generation_fences(generation);
        if fences.is_empty() {
            return Ok(());
        }
        // SAFETY: all fences belong to this device and were reserved only for this generation.
        unsafe { device.wait_for_fences(&fences, true, u64::MAX) }?;
        let completed = self.present_fences.complete_generation(generation);
        for _ in 0..completed {
            self.retired_swapchains.present_fence_completed(generation);
        }
        Ok(())
    }

    pub(crate) fn recreate_swapchain(&mut self) -> Result<(), RenderError> {
        if let Err(error) = self.poll_swapchain_retirement() {
            self.fail_all_queued_captures("swapchain retirement polling failed");
            return Err(error);
        }
        let capabilities = unsafe {
            self.surface_loader()?
                .get_physical_device_surface_capabilities(self.physical_device, self.surface()?)
        }?;
        if usable_surface_extent(capabilities, self.output_extent).is_none() {
            self.swapchain_dirty = true;
            return Ok(());
        }
        let device = self.device()?.clone();
        let retired_queue_full = self.retired_swapchains.is_full();
        if self.pending_swapchain_drop.is_some() || retired_queue_full {
            // SAFETY: overflow fallback waits for graphics work before releasing retired swapchains.
            unsafe { device.device_wait_idle() }?;
            if let Some(generation) = self
                .pending_swapchain_drop
                .as_ref()
                .map(|bundle| bundle.generation)
            {
                if self.capabilities.present_fence {
                    self.wait_present_fences_for_generation(&device, generation)?;
                }
                drop(self.pending_swapchain_drop.take());
            }
            if retired_queue_full {
                if let Some(generation) = self.retired_swapchains.oldest_generation() {
                    self.wait_present_fences_for_generation(&device, generation)?;
                    if self.retired_swapchains.oldest_generation() == Some(generation) {
                        drop(self.retired_swapchains.remove_oldest_after_idle());
                    }
                } else {
                    drop(self.retired_swapchains.remove_oldest_after_idle());
                }
            }
        }
        self.flush_uploads()?;
        self.poll_uploads()?;
        let latency = self.latency.clone();
        let replacement_generation = self.swapchain_generation.saturating_add(1);
        let instance = self.instance()?.clone();
        let swapchain_loader = self.swapchain_loader()?.clone();
        let surface_loader = self.surface_loader()?.clone();
        let physical_device = self.physical_device;
        let surface = self.surface()?;
        let surface_format = self.surface_format;
        let output_extent = self.output_extent;
        let requested_present_mode = self.config.present_mode;
        let request_window_alpha = self.config.premultiplied_window_alpha;
        let present_fence_mode = self.capabilities.present_fence;
        let submission_generation = self.submission_generation;
        recreate_swapchain(
            &mut self.swapchain,
            |bundle| bundle.handle,
            || {
                let plan = SwapchainBundle::prepare(
                    &surface_loader,
                    physical_device,
                    surface,
                    surface_format,
                    output_extent,
                    capabilities,
                    requested_present_mode,
                    request_window_alpha,
                    latency.is_some(),
                    replacement_generation,
                )?;
                if let Some(latency) = latency.as_deref() {
                    latency.lock_swapchain().replace(vk::SwapchainKHR::null());
                }
                Ok(plan)
            },
            |previous_swapchain| {
                let old_image_count = previous_swapchain.images.len();
                let previous_generation = previous_swapchain.generation;
                let overflow = if present_fence_mode {
                    self.retired_swapchains.retire_present_fence(
                        previous_swapchain,
                        submission_generation,
                        previous_generation,
                        self.present_fences.outstanding(previous_generation),
                    )
                } else {
                    self.retired_swapchains.retire(
                        previous_swapchain,
                        submission_generation,
                        replacement_generation,
                        old_image_count,
                    )
                };
                if let Some(oldest) = overflow {
                    self.pending_swapchain_drop = Some(oldest);
                    // SAFETY: the old generation remains owned while submissions are waited.
                    unsafe { device.device_wait_idle() }?;
                    if present_fence_mode {
                        let generation = self
                            .pending_swapchain_drop
                            .as_ref()
                            .map(|bundle| bundle.generation)
                            .ok_or(RenderError::InvalidState(
                                "pending retired swapchain отсутствует",
                            ))?;
                        let fences = self.present_fences.generation_fences(generation);
                        if !fences.is_empty() {
                            // SAFETY: these fences belong to this device and track this generation's queued presents.
                            unsafe { device.wait_for_fences(&fences, true, u64::MAX) }?;
                            let completed = self.present_fences.complete_generation(generation);
                            for _ in 0..completed {
                                self.retired_swapchains.present_fence_completed(generation);
                            }
                        }
                    }
                }
                Ok(())
            },
            |plan, old_swapchain| {
                SwapchainBundle::create(plan, &instance, &device, &swapchain_loader, old_swapchain)
            },
        )?;
        let new_swapchain = self
            .swapchain
            .as_ref()
            .ok_or(RenderError::InvalidState("новый swapchain отсутствует"))?;
        // Reflex now points at the new swapchain; retired handles remain outside its lock.
        if let Some(latency) = latency.as_deref() {
            latency.lock_swapchain().replace(new_swapchain.handle);
        }
        self.present_mode = new_swapchain.present_mode;
        // If the requested mode fails or disappears, keep Solid for the rest of this
        // renderer's lifetime. The caller can now restore its native window attributes.
        self.config.premultiplied_window_alpha = new_swapchain.premultiplied_window_alpha;
        if self.present_mode == self.config.present_mode {
            self.last_warned_present_mode = None;
        } else if self.last_warned_present_mode != Some(self.present_mode) {
            eprintln!(
                "requested present mode {:?} is unavailable; using {:?}",
                self.config.present_mode, self.present_mode
            );
            self.last_warned_present_mode = Some(self.present_mode);
        }
        self.swapchain_generation = replacement_generation;
        self.swapchain_dirty = false;
        if self.pending_swapchain_drop.is_some() {
            if self.capabilities.present_fence {
                let generation = self
                    .pending_swapchain_drop
                    .as_ref()
                    .map(|bundle| bundle.generation)
                    .ok_or(RenderError::InvalidState(
                        "pending retired swapchain отсутствует",
                    ))?;
                self.wait_present_fences_for_generation(&device, generation)?;
            }
            drop(self.pending_swapchain_drop.take());
        }
        Ok(())
    }
}

fn recreate_swapchain<T, P, E>(
    active: &mut Option<T>,
    handle: impl FnOnce(&T) -> vk::SwapchainKHR,
    prepare: impl FnOnce() -> Result<P, E>,
    retire: impl FnOnce(T) -> Result<(), E>,
    create: impl FnOnce(P, vk::SwapchainKHR) -> Result<T, E>,
) -> Result<(), E> {
    let plan = prepare()?;
    let retired = active.take();
    let old_handle = retired.as_ref().map_or(vk::SwapchainKHR::null(), handle);
    if let Some(retired) = retired {
        retire(retired)?;
    }
    *active = Some(create(plan, old_handle)?);
    Ok(())
}

pub(crate) fn select_present_mode(
    requested: PresentMode,
    supported: &[vk::PresentModeKHR],
) -> vk::PresentModeKHR {
    let requested = requested.vk();
    if supported.contains(&requested) {
        requested
    } else {
        vk::PresentModeKHR::FIFO
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AcquireAction {
    Acquired { image_index: u32, suboptimal: bool },
    OutOfDate,
    Skipped,
    Failed(vk::Result),
}

pub(crate) enum AcquireImageError {
    BeforeAcquire(RenderError),
    AfterAcquire(RenderError),
}

pub(crate) fn classify_acquire_result(result: Result<(u32, bool), vk::Result>) -> AcquireAction {
    match result {
        Ok((image_index, suboptimal)) => AcquireAction::Acquired {
            image_index,
            suboptimal,
        },
        Err(vk::Result::ERROR_OUT_OF_DATE_KHR) => AcquireAction::OutOfDate,
        Err(vk::Result::TIMEOUT | vk::Result::NOT_READY) => AcquireAction::Skipped,
        Err(error) => AcquireAction::Failed(error),
    }
}

pub(crate) fn choose_surface_format(
    instance: &ash::Instance,
    physical_device: vk::PhysicalDevice,
    formats: &[vk::SurfaceFormatKHR],
) -> Option<vk::SurfaceFormatKHR> {
    if formats.len() == 1 && formats[0].format == vk::Format::UNDEFINED {
        // SAFETY: the legacy UNDEFINED surface format lets the application choose a format.
        let properties = unsafe {
            instance
                .get_physical_device_format_properties(physical_device, vk::Format::B8G8R8A8_SRGB)
        };
        return properties
            .optimal_tiling_features
            .contains(SURFACE_FORMAT_FEATURES)
            .then_some(vk::SurfaceFormatKHR {
                format: vk::Format::B8G8R8A8_SRGB,
                color_space: formats[0].color_space,
            });
    }
    let mut supported = Vec::new();
    for format in formats {
        // SAFETY: format properties are queried for a format reported by this surface's physical device.
        let properties = unsafe {
            instance.get_physical_device_format_properties(physical_device, format.format)
        };
        if properties
            .optimal_tiling_features
            .contains(SURFACE_FORMAT_FEATURES)
        {
            supported.push(*format);
        }
    }
    supported
        .iter()
        .find(|format| {
            format.format == vk::Format::B8G8R8A8_SRGB
                && format.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
        })
        .copied()
        .or_else(|| supported.first().copied())
}

pub(crate) struct SwapchainBundle {
    pub(crate) instance: ash::Instance,
    pub(crate) device: ash::Device,
    pub(crate) handle: vk::SwapchainKHR,
    pub(crate) images: Vec<vk::Image>,
    pub(crate) views: Vec<vk::ImageView>,
    pub(crate) render_finished: Vec<vk::Semaphore>,
    pub(crate) extent: vk::Extent2D,
    pub(crate) present_mode: PresentMode,
    pub(crate) generation: u64,
    pub(crate) premultiplied_window_alpha: bool,
    /// Изображения созданы с `TRANSFER_SRC`: доступен захват окна.
    pub(crate) transfer_src: bool,
}

struct SwapchainPlan {
    surface: vk::SurfaceKHR,
    surface_format: vk::SurfaceFormatKHR,
    extent: vk::Extent2D,
    image_count: u32,
    alpha: SwapchainAlpha,
    current_transform: vk::SurfaceTransformFlagsKHR,
    selected_present_mode: vk::PresentModeKHR,
    image_usage: vk::ImageUsageFlags,
    transfer_src: bool,
    low_latency: bool,
    generation: u64,
}

impl SwapchainBundle {
    #[allow(clippy::too_many_arguments)]
    fn prepare(
        surface_loader: &ash::khr::surface::Instance,
        physical_device: vk::PhysicalDevice,
        surface: vk::SurfaceKHR,
        surface_format: vk::SurfaceFormatKHR,
        requested_extent: vk::Extent2D,
        capabilities: vk::SurfaceCapabilitiesKHR,
        requested_present_mode: PresentMode,
        request_window_alpha: bool,
        low_latency: bool,
        generation: u64,
    ) -> Result<SwapchainPlan, RenderError> {
        if !capabilities.supported_usage_flags.contains(SWAPCHAIN_USAGE) {
            return Err(RenderError::Unsupported(
                "surface больше не поддерживает COLOR_ATTACHMENT".to_owned(),
            ));
        }
        let extent = usable_surface_extent(capabilities, requested_extent)
            .ok_or(RenderError::InvalidConfig("swapchain extent равен нулю"))?;
        let mut image_count = capabilities.min_image_count.saturating_add(1);
        if capabilities.max_image_count != 0 {
            image_count = image_count.min(capabilities.max_image_count);
        }
        let alpha = SwapchainAlpha::select(
            capabilities.supported_composite_alpha,
            surface_format,
            request_window_alpha,
        )
        .ok_or_else(|| {
            RenderError::Unsupported("surface не поддерживает composite alpha".to_owned())
        })?;
        // SAFETY: the physical device and surface belong to this live instance.
        let present_modes = unsafe {
            surface_loader.get_physical_device_surface_present_modes(physical_device, surface)
        }?;
        let selected_present_mode = select_present_mode(requested_present_mode, &present_modes);
        // TRANSFER_SRC нужен только захвату окна, поэтому он необязателен.
        let transfer_src = capabilities
            .supported_usage_flags
            .contains(vk::ImageUsageFlags::TRANSFER_SRC);
        let image_usage = if transfer_src {
            SWAPCHAIN_USAGE | vk::ImageUsageFlags::TRANSFER_SRC
        } else {
            SWAPCHAIN_USAGE
        };
        Ok(SwapchainPlan {
            surface,
            surface_format,
            extent,
            image_count,
            alpha,
            current_transform: capabilities.current_transform,
            selected_present_mode,
            image_usage,
            transfer_src,
            low_latency,
            generation,
        })
    }

    fn create(
        plan: SwapchainPlan,
        instance: &ash::Instance,
        device: &ash::Device,
        loader: &ash::khr::swapchain::Device,
        old_swapchain: vk::SwapchainKHR,
    ) -> Result<Self, RenderError> {
        let SwapchainPlan {
            surface,
            surface_format,
            extent,
            image_count,
            alpha,
            current_transform,
            selected_present_mode,
            image_usage,
            transfer_src,
            low_latency,
            generation,
        } = plan;
        let mut create_info = vk::SwapchainCreateInfoKHR::default()
            .surface(surface)
            .min_image_count(image_count)
            .image_format(surface_format.format)
            .image_color_space(surface_format.color_space)
            .image_extent(extent)
            .image_array_layers(1)
            .image_usage(image_usage)
            .image_sharing_mode(vk::SharingMode::EXCLUSIVE)
            .pre_transform(current_transform)
            .present_mode(selected_present_mode)
            .clipped(true);
        let mut latency_create_info =
            vk::SwapchainLatencyCreateInfoNV::default().latency_mode_enable(low_latency);
        if low_latency {
            create_info = create_info.push_next(&mut latency_create_info);
        }
        let (handle, premultiplied_window_alpha) =
            alpha.create(old_swapchain, |mode, previous| {
                // SAFETY: both alpha modes were checked against the current surface capabilities.
                // Only the first attempt can reference the old swapchain, which is now retired.
                unsafe {
                    loader.create_swapchain(
                        &create_info.composite_alpha(mode).old_swapchain(previous),
                        None,
                    )
                }
            })?;
        let mut bundle = Self {
            instance: instance.clone(),
            device: device.clone(),
            handle,
            images: Vec::new(),
            views: Vec::new(),
            render_finished: Vec::new(),
            extent,
            present_mode: PresentMode::from_vk(selected_present_mode),
            generation,
            premultiplied_window_alpha,
            transfer_src,
        };
        // SAFETY: the swapchain was just created by this loader and is still alive.
        bundle.images = unsafe { loader.get_swapchain_images(bundle.handle) }?;
        for &image in &bundle.images {
            let view_info = vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(surface_format.format)
                .components(vk::ComponentMapping::default())
                .subresource_range(color_subresource_range());
            // SAFETY: the view matches the swapchain image format and its single color subresource.
            let view = unsafe { device.create_image_view(&view_info, None) }?;
            bundle.views.push(view);
            // SAFETY: a default semaphore create info is valid for a binary semaphore.
            let semaphore =
                unsafe { device.create_semaphore(&vk::SemaphoreCreateInfo::default(), None) }?;
            bundle.render_finished.push(semaphore);
        }
        Ok(bundle)
    }
}

impl Drop for SwapchainBundle {
    fn drop(&mut self) {
        for semaphore in self.render_finished.drain(..) {
            // SAFETY: renderer waits for slot submissions and either the present-fence or heuristic retirement condition; teardown accepts device loss.
            unsafe { self.device.destroy_semaphore(semaphore, None) };
        }
        for view in self.views.drain(..) {
            // SAFETY: views of swapchain images are destroyed before the swapchain that owns the images.
            unsafe { self.device.destroy_image_view(view, None) };
        }
        if self.handle != vk::SwapchainKHR::null() {
            let loader = ash::khr::swapchain::Device::new(&self.instance, &self.device);
            // SAFETY: the renderer proves the selected retirement condition before Drop, or teardown observes device loss.
            unsafe { loader.destroy_swapchain(self.handle, None) };
            self.handle = vk::SwapchainKHR::null();
        }
    }
}

/// Получает swapchain image; `None` означает, что кадр нужно пропустить.
pub(crate) fn acquire_image(
    swapchain_loader: &ash::khr::swapchain::Device,
    swapchain: vk::SwapchainKHR,
    image_available: vk::Semaphore,
    image_count: usize,
    swapchain_dirty: &mut bool,
) -> Result<Option<(usize, bool)>, AcquireImageError> {
    // SAFETY: swapchain живёт в renderer до окончания acquire и получает валидный semaphore.
    let acquire_result = unsafe {
        swapchain_loader.acquire_next_image(
            swapchain,
            ACQUIRE_TIMEOUT_NS,
            image_available,
            vk::Fence::null(),
        )
    };
    let (image_index, suboptimal) = match classify_acquire_result(acquire_result) {
        AcquireAction::Acquired {
            image_index,
            suboptimal,
        } => (image_index, suboptimal),
        AcquireAction::OutOfDate => {
            *swapchain_dirty = true;
            return Ok(None);
        }
        AcquireAction::Skipped => {
            // TIMEOUT/NOT_READY do not signal image_available; the fence is still signaled,
            // frame_slot is unchanged, and reset_fences runs only after a successful acquire.
            return Ok(None);
        }
        AcquireAction::Failed(error) => {
            return Err(AcquireImageError::BeforeAcquire(RenderError::Vulkan(error)));
        }
    };
    let image_index = image_index as usize;
    if image_index >= image_count {
        *swapchain_dirty = true;
        return Err(AcquireImageError::AfterAcquire(RenderError::InvalidState(
            "Vulkan вернул неверный индекс swapchain image",
        )));
    }
    Ok(Some((image_index, suboptimal)))
}

pub(crate) fn select_surface_extent(
    capabilities: vk::SurfaceCapabilitiesKHR,
    requested: vk::Extent2D,
) -> vk::Extent2D {
    if capabilities.current_extent.width != u32::MAX {
        capabilities.current_extent
    } else {
        vk::Extent2D {
            width: requested.width.clamp(
                capabilities.min_image_extent.width,
                capabilities.max_image_extent.width,
            ),
            height: requested.height.clamp(
                capabilities.min_image_extent.height,
                capabilities.max_image_extent.height,
            ),
        }
    }
}

pub(crate) fn usable_surface_extent(
    capabilities: vk::SurfaceCapabilitiesKHR,
    requested: vk::Extent2D,
) -> Option<vk::Extent2D> {
    if requested.width == 0 || requested.height == 0 {
        return None;
    }
    let extent = select_surface_extent(capabilities, requested);
    (extent.width != 0 && extent.height != 0).then_some(extent)
}

pub(crate) fn select_composite_alpha(
    supported: vk::CompositeAlphaFlagsKHR,
) -> Option<vk::CompositeAlphaFlagsKHR> {
    [
        vk::CompositeAlphaFlagsKHR::OPAQUE,
        vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::POST_MULTIPLIED,
        vk::CompositeAlphaFlagsKHR::INHERIT,
    ]
    .into_iter()
    .find(|alpha| supported.contains(*alpha))
}

#[derive(Debug, PartialEq, Eq)]
struct SwapchainAlpha {
    selected: vk::CompositeAlphaFlagsKHR,
    window_alpha: bool,
    fallback: Option<vk::CompositeAlphaFlagsKHR>,
}

impl SwapchainAlpha {
    fn select(
        supported: vk::CompositeAlphaFlagsKHR,
        format: vk::SurfaceFormatKHR,
        requested: bool,
    ) -> Option<Self> {
        let premultiplied = vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED;
        if requested
            && supported.contains(premultiplied)
            && format.color_space == vk::ColorSpaceKHR::SRGB_NONLINEAR
            && matches!(
                format.format,
                vk::Format::B8G8R8A8_SRGB
                    | vk::Format::B8G8R8A8_UNORM
                    | vk::Format::R8G8B8A8_SRGB
                    | vk::Format::R8G8B8A8_UNORM
            )
        {
            return Some(Self {
                selected: premultiplied,
                window_alpha: true,
                fallback: select_composite_alpha(supported & !premultiplied),
            });
        }
        Some(Self {
            selected: select_composite_alpha(supported)?,
            window_alpha: false,
            fallback: None,
        })
    }

    fn create(
        self,
        old: vk::SwapchainKHR,
        mut create: impl FnMut(
            vk::CompositeAlphaFlagsKHR,
            vk::SwapchainKHR,
        ) -> Result<vk::SwapchainKHR, vk::Result>,
    ) -> Result<(vk::SwapchainKHR, bool), vk::Result> {
        match create(self.selected, old) {
            Ok(handle) => Ok((handle, self.window_alpha)),
            Err(error)
                if let Some(fallback) = self.fallback
                    && !matches!(
                        error,
                        vk::Result::ERROR_DEVICE_LOST
                            | vk::Result::ERROR_OUT_OF_HOST_MEMORY
                            | vk::Result::ERROR_OUT_OF_DEVICE_MEMORY
                            | vk::Result::ERROR_SURFACE_LOST_KHR
                    ) =>
            {
                log::warn!("Premultiplied window swapchain was rejected ({error:?}); using Solid");
                // Even a failed vkCreateSwapchainKHR retires a non-null oldSwapchain.
                create(fallback, vk::SwapchainKHR::null()).map(|handle| (handle, false))
            }
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SwapchainAlpha, recreate_swapchain};
    use ash::vk::{self, Handle as _};

    #[test]
    fn window_alpha_requires_opt_in_premultiplied_mode_and_a_supported_rgba_format() {
        let opaque = vk::CompositeAlphaFlagsKHR::OPAQUE;
        let pre = vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED;
        let inherit = vk::CompositeAlphaFlagsKHR::INHERIT;
        let surface = |format| {
            vk::SurfaceFormatKHR::default()
                .format(format)
                .color_space(vk::ColorSpaceKHR::SRGB_NONLINEAR)
        };
        let rgba = surface(vk::Format::B8G8R8A8_SRGB);
        let select =
            |modes, format, requested| SwapchainAlpha::select(modes, format, requested).unwrap();
        assert_eq!(
            select(opaque | pre, rgba, true),
            SwapchainAlpha {
                selected: pre,
                window_alpha: true,
                fallback: Some(opaque),
            }
        );
        for (modes, format, requested, expected) in [
            (opaque | pre, rgba, false, opaque),
            (opaque | inherit, rgba, true, opaque),
            (inherit, rgba, true, inherit),
            (
                opaque | pre,
                surface(vk::Format::B8G8R8_UNORM),
                true,
                opaque,
            ),
            (
                opaque | pre,
                rgba.color_space(vk::ColorSpaceKHR::HDR10_ST2084_EXT),
                true,
                opaque,
            ),
        ] {
            let alpha = select(modes, format, requested);
            assert_eq!(alpha.selected, expected);
            assert!(!alpha.window_alpha);
            assert!(alpha.fallback.is_none());
        }
    }

    #[test]
    fn a_rejected_alpha_swapchain_retries_once_without_a_retired_handle() {
        let opaque = vk::CompositeAlphaFlagsKHR::OPAQUE;
        let pre = vk::CompositeAlphaFlagsKHR::PRE_MULTIPLIED;
        let alpha = || SwapchainAlpha {
            selected: pre,
            window_alpha: true,
            fallback: Some(opaque),
        };
        let old = vk::SwapchainKHR::from_raw(8);
        let new = vk::SwapchainKHR::from_raw(9);
        let mut attempts = Vec::new();
        assert_eq!(
            alpha().create(old, |mode, previous| {
                attempts.push((mode, previous));
                if mode == pre {
                    Err(vk::Result::ERROR_INITIALIZATION_FAILED)
                } else {
                    Ok(new)
                }
            }),
            Ok((new, false))
        );
        assert_eq!(attempts, [(pre, old), (opaque, vk::SwapchainKHR::null())]);
        for root_cause in [
            vk::Result::ERROR_DEVICE_LOST,
            vk::Result::ERROR_OUT_OF_HOST_MEMORY,
            vk::Result::ERROR_OUT_OF_DEVICE_MEMORY,
            vk::Result::ERROR_SURFACE_LOST_KHR,
        ] {
            let mut count = 0;
            assert_eq!(
                alpha().create(old, |_, _| {
                    count += 1;
                    Err(root_cause)
                }),
                Err(root_cause)
            );
            assert_eq!(count, 1);
        }
    }

    #[test]
    fn preparation_failure_keeps_active_swapchain_and_next_attempt_uses_its_handle() {
        let old_handle = vk::SwapchainKHR::from_raw(7);
        let mut active = Some(old_handle);
        let mut retired = Vec::new();
        let first_attempt = recreate_swapchain(
            &mut active,
            |handle| *handle,
            || Err::<(), _>("prepare failed"),
            |handle| {
                retired.push(handle);
                Ok::<_, &'static str>(())
            },
            |_, _| panic!("create must not run after preparation fails"),
        );
        assert_eq!(first_attempt, Err("prepare failed"));
        assert_eq!(active, Some(old_handle));
        assert!(retired.is_empty());

        let second_attempt = recreate_swapchain(
            &mut active,
            |handle| *handle,
            || Ok::<_, &'static str>(()),
            |handle| {
                retired.push(handle);
                Ok::<_, &'static str>(())
            },
            |(), handle| {
                assert_eq!(handle, old_handle);
                Ok(vk::SwapchainKHR::from_raw(8))
            },
        );
        assert_eq!(second_attempt, Ok(()));
        assert_eq!(retired, vec![old_handle]);
        assert_eq!(active, Some(vk::SwapchainKHR::from_raw(8)));
    }

    #[test]
    fn failed_recreation_keeps_old_handle_retired_and_next_attempt_uses_null() {
        let old_handle = vk::SwapchainKHR::from_raw(7);
        let mut active = Some(old_handle);
        let mut retired = Vec::new();
        let first_attempt = recreate_swapchain(
            &mut active,
            |handle| *handle,
            || Ok::<_, &'static str>(()),
            |handle| {
                retired.push(handle);
                Ok::<_, &'static str>(())
            },
            |(), handle| {
                assert_eq!(handle, old_handle);
                Err("create failed")
            },
        );
        assert_eq!(first_attempt, Err("create failed"));
        assert_eq!(retired, vec![old_handle]);
        assert_eq!(active, None);

        let second_attempt = recreate_swapchain(
            &mut active,
            |handle| *handle,
            || Ok::<_, &'static str>(()),
            |handle| {
                retired.push(handle);
                Ok::<_, &'static str>(())
            },
            |(), handle| {
                assert_eq!(handle, vk::SwapchainKHR::null());
                Ok(vk::SwapchainKHR::from_raw(8))
            },
        );
        assert_eq!(second_attempt, Ok(()));
        assert_eq!(retired, vec![old_handle]);
        assert_eq!(active, Some(vk::SwapchainKHR::from_raw(8)));
    }
}
