//! Состояние временного сглаживания и апскейлеров (TAA, FSR, DLSS) для каждого вида.

use crate::*;

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TemporalBackend {
    Taa,
    Fsr,
    Dlss,
}

#[cfg(any(windows, test))]
pub(crate) fn select_temporal_backend(
    anti_aliasing: AntiAliasing,
    fsr_available: bool,
    dlss_available: bool,
) -> TemporalBackend {
    match anti_aliasing {
        AntiAliasing::Fsr if fsr_available => TemporalBackend::Fsr,
        AntiAliasing::Dlss if dlss_available => TemporalBackend::Dlss,
        _ => TemporalBackend::Taa,
    }
}

#[derive(Default)]
pub(crate) struct TemporalView {
    pub(crate) ssr: ssr::History,
    pub(crate) foliage: FoliageHistory,
    pub(crate) state: TemporalState,
    pub(crate) history: Option<TemporalHistory>,
    pub(crate) last_submitted_at: Option<Instant>,
    /// Адаптация экспозиции вида; общая для всех кадровых слотов вида.
    pub(crate) exposure: ExposureHistory,
    /// Буфер экспозиции вида; создаётся при первом кадре вида.
    pub(crate) exposure_resources: Option<ExposureResources>,
    #[cfg(windows)]
    pub(crate) fsr: Option<Box<FsrView>>,
    #[cfg(windows)]
    pub(crate) fsr_attempted: bool,
    #[cfg(windows)]
    pub(crate) fsr_error: Option<String>,
    #[cfg(windows)]
    pub(crate) fsr_extents: Option<([u32; 2], [u32; 2])>,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) dlss: Option<Box<DlssView>>,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) dlss_attempted: bool,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) dlss_error: Option<String>,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) dlss_extents: Option<([u32; 2], [u32; 2])>,
}

pub(crate) struct TemporalHistory {
    pub(crate) extent: vk::Extent2D,
    pub(crate) images: [DeviceImage; 2],
    pub(crate) layouts: [vk::ImageLayout; 2],
}

#[cfg(windows)]
pub(crate) struct FsrView {
    pub(crate) context: fsr::FfxContext,
    pub(crate) output: DeviceImage,
    pub(crate) exposure: DeviceImage,
    pub(crate) render_extent: vk::Extent2D,
    pub(crate) output_extent: vk::Extent2D,
    pub(crate) output_layout: vk::ImageLayout,
    pub(crate) exposure_layout: vk::ImageLayout,
}

#[cfg(windows)]
impl FsrView {
    pub(crate) fn new(
        api: &Arc<fsr::FfxApi>,
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        render_extent: vk::Extent2D,
        output_extent: vk::Extent2D,
    ) -> Result<Self, RenderError> {
        let context = api
            .create_upscale_context(
                device.handle(),
                physical_device,
                instance.fp_v1_0().get_device_proc_addr,
                [render_extent.width, render_extent.height],
                [output_extent.width, output_extent.height],
            )
            .map_err(|error| RenderError::Unsupported(format!("FSR context: {error}")))?;
        let output = DeviceImage::new(
            instance,
            device,
            physical_device,
            output_extent,
            OFFSCREEN_FORMAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            color_subresource_range(),
        )?;
        let exposure = DeviceImage::new(
            instance,
            device,
            physical_device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R32_SFLOAT,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            color_subresource_range(),
        )?;
        Ok(Self {
            context,
            output,
            exposure,
            render_extent,
            output_extent,
            output_layout: vk::ImageLayout::UNDEFINED,
            exposure_layout: vk::ImageLayout::UNDEFINED,
        })
    }
}

#[cfg(all(windows, feature = "dlss"))]
pub(crate) struct DlssView {
    pub(crate) output: DeviceImage,
    pub(crate) exposure: DeviceImage,
    pub(crate) render_extent: vk::Extent2D,
    pub(crate) output_extent: vk::Extent2D,
    pub(crate) output_layout: vk::ImageLayout,
    pub(crate) exposure_layout: vk::ImageLayout,
    pub(crate) feature: Option<usize>,
}

#[cfg(all(windows, feature = "dlss"))]
impl DlssView {
    pub(crate) fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        render_extent: vk::Extent2D,
        output_extent: vk::Extent2D,
    ) -> Result<Self, RenderError> {
        let output = DeviceImage::new(
            instance,
            device,
            physical_device,
            output_extent,
            OFFSCREEN_FORMAT,
            vk::ImageUsageFlags::STORAGE | vk::ImageUsageFlags::SAMPLED,
            color_subresource_range(),
        )?;
        let exposure = DeviceImage::new(
            instance,
            device,
            physical_device,
            vk::Extent2D {
                width: 1,
                height: 1,
            },
            vk::Format::R32_SFLOAT,
            vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED,
            color_subresource_range(),
        )?;
        Ok(Self {
            output,
            exposure,
            render_extent,
            output_extent,
            output_layout: vk::ImageLayout::UNDEFINED,
            exposure_layout: vk::ImageLayout::UNDEFINED,
            feature: None,
        })
    }
}

#[cfg(all(windows, feature = "dlss"))]
impl Drop for DlssView {
    fn drop(&mut self) {
        if let Some(feature) = self.feature.take() {
            dlss::release_feature(feature);
        }
    }
}

impl TemporalHistory {
    pub(crate) fn new(
        instance: &ash::Instance,
        device: &ash::Device,
        physical_device: vk::PhysicalDevice,
        extent: vk::Extent2D,
    ) -> Result<Self, RenderError> {
        let images = [
            DeviceImage::new(
                instance,
                device,
                physical_device,
                extent,
                OFFSCREEN_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                color_subresource_range(),
            )?,
            DeviceImage::new(
                instance,
                device,
                physical_device,
                extent,
                OFFSCREEN_FORMAT,
                vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
                color_subresource_range(),
            )?,
        ];
        Ok(Self {
            extent,
            images,
            layouts: [vk::ImageLayout::UNDEFINED; 2],
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum TemporalViewId {
    Screen,
    Viewport(ViewportId),
}

#[derive(Clone, Copy)]
pub(crate) struct TemporalSubmission {
    pub(crate) view: TemporalViewId,
    pub(crate) plan: TemporalPlan,
    pub(crate) foliage: FoliageSnapshot,
    /// Решение адаптации экспозиции кадра вида (`None` — ручной кадр); фиксируется после
    /// успешного submit.
    pub(crate) exposure: Option<ExposureFrame>,
    pub(crate) layouts: Option<[vk::ImageLayout; 2]>,
    #[cfg(windows)]
    pub(crate) fsr_used: bool,
    #[cfg(all(windows, feature = "dlss"))]
    pub(crate) dlss_used: bool,
    pub(crate) submitted_at: Instant,
}

pub(crate) fn ensure_temporal_history(
    instance: &ash::Instance,
    device: &ash::Device,
    physical_device: vk::PhysicalDevice,
    temporal: &mut TemporalView,
    output_extent: vk::Extent2D,
    retired: &mut RetireQueue<RetiredResource>,
) -> Result<(), RenderError> {
    if temporal
        .history
        .as_ref()
        .is_some_and(|history| history.extent == output_extent)
    {
        return Ok(());
    }
    let replacement = TemporalHistory::new(instance, device, physical_device, output_extent)?;
    if let Some(previous) = temporal.history.replace(replacement) {
        retired.retire(RetiredResource::TemporalHistory(Box::new(previous)), 0);
    }
    Ok(())
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn ensure_fsr_view(
    instance: &ash::Instance,
    device: &ash::Device,
    physical_device: vk::PhysicalDevice,
    temporal: &mut TemporalView,
    api: &Arc<fsr::FfxApi>,
    render_extent: vk::Extent2D,
    output_extent: vk::Extent2D,
    retired: &mut RetireQueue<RetiredResource>,
) -> Result<(), String> {
    let render_size = [render_extent.width, render_extent.height];
    let output_size = [output_extent.width, output_extent.height];
    if temporal.fsr_extents == Some((render_size, output_size)) {
        if temporal.fsr.is_some() {
            return Ok(());
        }
        if temporal.fsr_attempted {
            return Err(temporal
                .fsr_error
                .clone()
                .unwrap_or_else(|| "FSR context creation failed".to_owned()));
        }
    }
    if temporal.fsr_extents != Some((render_size, output_size)) {
        temporal.fsr_extents = Some((render_size, output_size));
        temporal.fsr_attempted = false;
        temporal.fsr_error = None;
    }
    if temporal
        .fsr
        .as_ref()
        .is_some_and(|fsr| fsr.render_extent == render_extent && fsr.output_extent == output_extent)
    {
        return Ok(());
    }
    if let Some(previous) = temporal.fsr.take() {
        retired.retire(RetiredResource::FsrView(previous), 0);
    }
    temporal.fsr_attempted = true;
    temporal.fsr_error = None;
    match FsrView::new(
        api,
        instance,
        device,
        physical_device,
        render_extent,
        output_extent,
    ) {
        Ok(fsr) => {
            temporal.fsr = Some(Box::new(fsr));
            Ok(())
        }
        Err(error) => {
            let error = error.to_string();
            temporal.fsr_error = Some(error.clone());
            temporal.fsr_attempted = true;
            Err(error)
        }
    }
}

#[cfg(all(windows, feature = "dlss"))]
pub(crate) fn ensure_dlss_view(
    instance: &ash::Instance,
    device: &ash::Device,
    physical_device: vk::PhysicalDevice,
    temporal: &mut TemporalView,
    render_extent: vk::Extent2D,
    output_extent: vk::Extent2D,
    retired: &mut RetireQueue<RetiredResource>,
) -> Result<(), String> {
    let render_size = [render_extent.width, render_extent.height];
    let output_size = [output_extent.width, output_extent.height];
    if temporal.dlss_extents == Some((render_size, output_size)) {
        if temporal.dlss.is_some() {
            return Ok(());
        }
        if temporal.dlss_attempted {
            return Err(temporal
                .dlss_error
                .clone()
                .unwrap_or_else(|| "DLSS view creation failed".to_owned()));
        }
    }
    if temporal.dlss_extents != Some((render_size, output_size)) {
        temporal.dlss_extents = Some((render_size, output_size));
        temporal.dlss_attempted = false;
        temporal.dlss_error = None;
    }
    if temporal.dlss.as_ref().is_some_and(|view| {
        view.render_extent == render_extent && view.output_extent == output_extent
    }) {
        return Ok(());
    }
    if let Some(previous) = temporal.dlss.take() {
        retired.retire(RetiredResource::DlssView(previous), 0);
    }
    temporal.dlss_attempted = true;
    temporal.dlss_error = None;
    match DlssView::new(
        instance,
        device,
        physical_device,
        render_extent,
        output_extent,
    ) {
        Ok(view) => {
            temporal.dlss = Some(Box::new(view));
            Ok(())
        }
        Err(error) => {
            let error = error.to_string();
            temporal.dlss_error = Some(error.clone());
            Err(error)
        }
    }
}

pub(crate) fn temporal_frame_delta_ms(previous: Option<Instant>, now: Instant) -> f32 {
    previous
        .and_then(|previous| now.checked_duration_since(previous))
        .map_or(1000.0 / 60.0, |elapsed| {
            (elapsed.as_secs_f32() * 1000.0).clamp(1.0, 1000.0)
        })
}

pub(crate) fn warn_temporal_fallback(backend: &str, warning_emitted: &mut bool, reason: &str) {
    if !*warning_emitted {
        eprintln!("{backend} unavailable; falling back to TAA: {reason}");
        *warning_emitted = true;
    }
}

/// Плоскости отсечения камеры из матрицы проекции для линеаризации глубины в DoF.
/// Формулы совпадают с `fsr_camera_parameters`; при неверной матрице берутся значения по умолчанию.
pub(crate) fn camera_near_far(projection: [[f32; 4]; 4]) -> [f32; 2] {
    let depth_scale = projection[2][2];
    let depth_offset = projection[3][2];
    let near = depth_offset / depth_scale;
    let far = depth_offset / (depth_scale + 1.0);
    if near.is_finite() && far.is_finite() && near > 0.0 && far > near {
        [near, far]
    } else {
        [0.1, 1000.0]
    }
}

#[cfg(windows)]
pub(crate) fn fsr_camera_parameters(projection: [[f32; 4]; 4]) -> [f32; 3] {
    let depth_scale = projection[2][2];
    let depth_offset = projection[3][2];
    let fov_scale = projection[1][1];
    let near = depth_offset / depth_scale;
    let far = depth_offset / (depth_scale + 1.0);
    let fov_y = 2.0 * (1.0 / fov_scale).atan();
    if near.is_finite()
        && far.is_finite()
        && fov_y.is_finite()
        && near > 0.0
        && far > near
        && fov_y > 0.0
        && fov_y < std::f32::consts::PI
    {
        [near, far, fov_y]
    } else {
        [0.1, 1000.0, std::f32::consts::FRAC_PI_3]
    }
}

pub(crate) fn temporal_key(
    render_extent: vk::Extent2D,
    output_extent: vk::Extent2D,
    anti_aliasing: AntiAliasing,
    debug_view: u32,
) -> TemporalKey {
    TemporalKey {
        render_extent: TemporalExtent {
            width: render_extent.width,
            height: render_extent.height,
        },
        output_extent: TemporalExtent {
            width: output_extent.width,
            height: output_extent.height,
        },
        anti_aliasing,
        debug_view,
    }
}

pub(crate) fn effective_view_settings(
    mut view: ViewSettings,
    debug_view: DebugView,
) -> ViewSettings {
    if debug_view != DebugView::Lit {
        view.anti_aliasing = AntiAliasing::None;
    }
    if debug_view.has_linear_output() {
        view.post.exposure.ev = 0.0;
        view.post.tonemapper = Tonemapper::None;
    }
    view
}

pub(crate) fn validate_debug_view(
    debug_view: DebugView,
    wireframe_supported: bool,
) -> Result<(), RenderError> {
    if debug_view == DebugView::Wireframe && !wireframe_supported {
        return Err(RenderError::InvalidConfig(
            "wireframe debug view requires fillModeNonSolid support",
        ));
    }
    Ok(())
}

/// Last successfully submitted deformation, independently owned by each view.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FoliageSnapshot {
    pub(crate) wind: terrain_foliage::Wind,
    pub(crate) time: f64,
    pub(crate) key: u64,
}
#[derive(Default)]
pub(crate) struct FoliageHistory(Option<FoliageSnapshot>);
impl FoliageHistory {
    pub(crate) fn previous(&self, current: FoliageSnapshot, reset: bool) -> FoliageSnapshot {
        self.0
            .filter(|old| !reset && old.key == current.key)
            .unwrap_or(current)
    }
    /// Ветер и время прошлого кадра вида; `None` после сброса. Деревья не зависят от тирейна,
    /// поэтому его смена (`key`) их скорость не сбрасывает.
    pub(crate) fn previous_wind(&self, reset: bool) -> Option<(Wind, f64)> {
        self.0.filter(|_| !reset).map(|old| (old.wind, old.time))
    }
    pub(crate) fn submitted(&mut self, current: FoliageSnapshot) {
        self.0 = Some(current);
    }
}
impl Renderer {
    pub(crate) fn foliage_snapshot(&self, frame: &Frame<'_>) -> FoliageSnapshot {
        FoliageSnapshot {
            wind: frame.wind,
            time: frame.scene_time,
            key: terrain_set_key(frame.terrains),
        }
    }
}

/// Identifies the drawn terrains. Published chunks are left out: the previous deformation depends
/// only on wind, time and position, so streaming must not reset the velocity of other foliage.
fn terrain_set_key(terrains: &[TerrainFrame]) -> u64 {
    terrains.iter().fold(0, |key, terrain| {
        key.wrapping_mul(1099511628211)
            .wrapping_add(terrain.id.0 as u64 + 1)
    })
}
#[cfg(test)]
mod foliage_history_tests {
    use super::*;
    #[test]
    fn views_keep_independent_wind_and_reset_on_resource_or_scene_change() {
        let first = FoliageSnapshot {
            wind: terrain_foliage::Wind {
                strength: 8.,
                gust_strength: 0.5,
                ..Default::default()
            },
            time: 1.,
            key: 1,
        };
        let mut a = FoliageHistory::default();
        let b = FoliageHistory::default();
        a.submitted(first);
        let current = FoliageSnapshot {
            time: 2.,
            wind: terrain_foliage::Wind::default(),
            ..first
        };
        assert_eq!(a.previous(current, false), first);
        assert_eq!(b.previous(current, false), current);
        assert_eq!(a.previous(current, true), current);
        let replaced = FoliageSnapshot { key: 9, ..current };
        assert_eq!(a.previous(replaced, false), replaced);
    }
    #[test]
    fn foliage_history_depends_on_the_drawn_terrains_only() {
        let frame = |ids: &[usize]| {
            let terrains: Vec<_> = ids
                .iter()
                .map(|id| TerrainFrame {
                    layer: 0,
                    compressed_preview: false,
                    id: TerrainId(*id),
                    origin: WorldPoint::from_meters([*id as f32; 3]),
                    casts_shadow: true,
                })
                .collect();
            terrain_set_key(&terrains)
        };
        assert_eq!(frame(&[1, 2]), frame(&[1, 2]));
        assert_ne!(frame(&[1, 2]), frame(&[2, 1]));
        assert_ne!(frame(&[1, 2]), frame(&[1]));
    }
    #[test]
    fn tree_wind_history_ignores_terrain_changes_but_not_reset() {
        let mut history = FoliageHistory::default();
        assert_eq!(history.previous_wind(false), None);
        let wind = Wind {
            strength: 4.,
            ..Default::default()
        };
        history.submitted(FoliageSnapshot {
            wind,
            time: 1.,
            key: 1,
        });
        assert_eq!(history.previous_wind(false), Some((wind, 1.)));
        assert_eq!(history.previous_wind(true), None);
    }
    #[test]
    fn zero_strength_has_zero_deformation_velocity() {
        let wind = terrain_foliage::Wind {
            gust_strength: 1.,
            ..Default::default()
        };
        let current = terrain_foliage::wind::displacement(wind, 100., [3., 0., -9.], 4., 1., 1.);
        let previous = terrain_foliage::wind::displacement(wind, 1., [3., 0., -9.], 4., 1., 1.);
        assert_eq!(
            std::array::from_fn::<_, 3, _>(|i| current[i] - previous[i]),
            [0.; 3]
        );
    }
    #[test]
    fn only_submission_consumes_reset_and_publication() {
        let mut history = FoliageHistory::default();
        let first = FoliageSnapshot {
            wind: terrain_foliage::Wind::default(),
            time: 1.,
            key: 1,
        };
        assert_eq!(history.previous(first, false), first);
        history.submitted(first);
        let next = FoliageSnapshot { time: 2., ..first };
        assert_eq!(history.previous(next, false), first);
        assert_eq!(history.previous(next, false), first); // discarded recording
        assert_eq!(history.previous(next, true), next);
        let publication = FoliageSnapshot { key: 2, ..next };
        assert_eq!(history.previous(publication, false), publication);
        let retry = FoliageSnapshot {
            time: 3.,
            ..publication
        };
        assert_eq!(history.previous(retry, false), retry);
        history.submitted(retry);
        assert_eq!(
            history.previous(FoliageSnapshot { time: 4., ..retry }, false),
            retry
        );
    }
}
