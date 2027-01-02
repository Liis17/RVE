//! Synchronous, immutable local radiance captures. Only a completed bake replaces a set.
use crate::*;
use std::collections::BTreeMap;

const LIMIT: usize = 8;
const EXTENT: vk::Extent2D = vk::Extent2D {
    width: ENVIRONMENT_SIZE,
    height: ENVIRONMENT_SIZE,
};

#[derive(Default)]
pub(crate) struct ProbeCache {
    views: BTreeMap<TemporalViewId, ProbeView>,
    generation: u64,
}

impl ProbeCache {
    pub(crate) fn generation_for(&self, id: TemporalViewId) -> u64 {
        self.views.get(&id).map_or(0, |v| v.status.generation)
    }
}
#[derive(Default)]
struct ProbeView {
    probes: Vec<ReflectionProbe>,
    environment: Option<FrameEnvironment>,
    baked: Option<Box<BakedProbes>>,
    request: bool,
    status: ProbeStatus,
}
impl ProbeView {
    fn compatible(&self, list: &[ReflectionProbe], environment: Option<FrameEnvironment>) -> bool {
        self.environment == environment && self.probes == list
    }
}

pub(crate) struct BakedProbes {
    /// Набор и таблица центров каждого кадрового слота: центры зависят от точки отсчёта вида, а
    /// кубы общие.
    slots: Vec<EnvironmentBindings>,
    _faces: DeviceImage,
}

fn selected(probes: &[ReflectionProbe]) -> Vec<ReflectionProbe> {
    let mut list = probes.to_vec();
    list.sort_unstable_by_key(|p| p.key);
    list.truncate(LIMIT);
    list
}

/// Центры пишутся в координатах вида `origin`. Зонд без точной позиции в точный вид не попадает:
/// его центр уводится далеко, и вес любой точки равен нулю.
pub(crate) fn probe_table(probes: &[ReflectionProbe], origin: ViewOrigin) -> Vec<u8> {
    // std140: count followed by center/transition and three axes/half sizes.
    let mut data = [0f32; 4 + LIMIT * 16];
    data[0] = probes.len() as f32;
    for (p, out) in probes.iter().zip(data[4..].as_chunks_mut::<16>().0) {
        out[..3].copy_from_slice(&p.center.in_view(origin).unwrap_or([1e9; 3]));
        out[3] = p.blend_distance;
        for axis in 0..3 {
            let start = 4 + axis * 4;
            out[start..start + 3].copy_from_slice(&p.axes[axis]);
            out[start + 3] = p.half_extents[axis];
        }
        if p.sphere {
            out[7] = -out[7];
        }
    }
    data.into_iter().flat_map(f32::to_ne_bytes).collect()
}

fn view_id(view: Option<ViewportId>) -> TemporalViewId {
    view.map_or(TemporalViewId::Screen, TemporalViewId::Viewport)
}

impl Renderer {
    /// None denotes the main window. The next populated frame supplies the capture inputs.
    pub fn request_probe_bake(&mut self, view: Option<ViewportId>) {
        self.probes.views.entry(view_id(view)).or_default().request = true;
    }
    /// Следующий кадр вида запечёт зонды `probes`: пора собирать [`Frame::probe_draws`].
    pub fn probe_bake_pending(&self, view: Option<ViewportId>, probes: &[ReflectionProbe]) -> bool {
        let Some(first) = probes.first() else {
            return false;
        };
        self.probes.views.get(&view_id(view)).is_none_or(|state| {
            state.request || state.probes.first().is_none_or(|p| p.scene != first.scene)
        })
    }
    pub fn probe_status(&self, view: Option<ViewportId>) -> ProbeStatus {
        self.probes
            .views
            .get(&view_id(view))
            .map(|v| v.status.clone())
            .unwrap_or_default()
    }
    pub fn mark_probes_stale(&mut self, view: Option<ViewportId>) {
        if let Some(v) = self.probes.views.get_mut(&view_id(view)) {
            v.status.stale = true;
        }
    }
    pub(crate) fn release_probes(&mut self, id: TemporalViewId) {
        if let Some(old) = self.probes.views.remove(&id).and_then(|v| v.baked) {
            self.retired.retire(RetiredResource::Probes(old), 0);
        }
    }
    pub(crate) fn prepare_probes(
        &mut self,
        id: TemporalViewId,
        frame: &Frame<'_>,
        slot: usize,
        global: vk::DescriptorSet,
    ) -> Result<vk::DescriptorSet, RenderError> {
        let Some(first) = frame.reflection_probes.first() else {
            self.release_probes(id);
            return Ok(global);
        };
        let list = selected(frame.reflection_probes);
        let mut state = self.probes.views.remove(&id).unwrap_or_default();
        let new_scene = state.probes.first().is_none_or(|p| p.scene != first.scene);
        let compatible = state.compatible(&list, frame.environment);
        if !compatible {
            if let Some(old) = state.baked.take() {
                self.retired.retire(RetiredResource::Probes(old), 0);
            }
            state.status = ProbeStatus {
                stale: true,
                ..Default::default()
            };
            state.probes = list;
            state.environment = frame.environment;
        }
        let omitted = frame.reflection_probes.len() - state.probes.len();
        if omitted > 0 && (new_scene || omitted != state.status.omitted) {
            log::warn!("reflection probe limit {LIMIT}: skipped {omitted}");
        }
        state.status.omitted = omitted;
        if new_scene || state.request {
            state.request = false;
            match self.bake_probes(frame, slot, &state.probes) {
                Ok(baked) => {
                    if let Some(old) = state.baked.replace(Box::new(baked)) {
                        self.retired.retire(RetiredResource::Probes(old), 0);
                    }
                    self.probes.generation += 1;
                    state.status = ProbeStatus {
                        generation: self.probes.generation,
                        ready: state.probes.len(),
                        omitted,
                        ..Default::default()
                    };
                }
                Err(error) => {
                    log::warn!("reflection probe bake failed: {error}");
                    state.status.error = Some(error.to_string());
                    state.status.stale = true;
                    if matches!(error, RenderError::Vulkan(vk::Result::ERROR_DEVICE_LOST)) {
                        self.probes.views.insert(id, state);
                        return Err(error);
                    }
                }
            }
        }
        // GPU закончил кадр этого слота, поэтому его таблицу можно переписать под текущий вид.
        let set = match &state.baked {
            Some(baked) => {
                let bindings = &baked.slots[slot];
                bindings
                    .table
                    .write(&probe_table(&state.probes, frame.origin))?;
                bindings.set
            }
            None => global,
        };
        self.probes.views.insert(id, state);
        Ok(if frame.debug_view == DebugView::Lit {
            set
        } else {
            global
        })
    }

    fn bake_probes(
        &mut self,
        frame: &Frame<'_>,
        slot: usize,
        probes: &[ReflectionProbe],
    ) -> Result<BakedProbes, RenderError> {
        let instance = self.instance()?.clone();
        let device = self.device()?.clone();
        let physical = self.physical_device;
        let layers = 6 * probes.len() as u32;
        // SAFETY: physical is selected from this instance.
        let format =
            unsafe { instance.get_physical_device_format_properties(physical, OFFSCREEN_FORMAT) };
        if !format.optimal_tiling_features.contains(
            vk::FormatFeatureFlags::BLIT_SRC
                | vk::FormatFeatureFlags::BLIT_DST
                | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR,
        ) {
            return Err(RenderError::Unsupported("probe HDR blit/filter".into()));
        }
        let usage = vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::SAMPLED;
        let src = vk::ImageUsageFlags::TRANSFER_SRC;
        let sampled = vk::ImageUsageFlags::SAMPLED;
        let storage = vk::ImageUsageFlags::STORAGE;
        for (flags, image_usage, size, mips, count) in [
            (
                vk::ImageCreateFlags::empty(),
                usage,
                PREFILTER_SIZE,
                PREFILTER_MIPS,
                layers,
            ),
            (
                vk::ImageCreateFlags::CUBE_COMPATIBLE,
                usage | storage,
                ENVIRONMENT_SIZE,
                ENVIRONMENT_MIPS,
                6,
            ),
            (
                vk::ImageCreateFlags::CUBE_COMPATIBLE,
                src | sampled | storage,
                PREFILTER_SIZE,
                PREFILTER_MIPS,
                6,
            ),
            (
                vk::ImageCreateFlags::empty(),
                src | sampled | vk::ImageUsageFlags::COLOR_ATTACHMENT,
                ENVIRONMENT_SIZE,
                1,
                1,
            ),
        ] {
            // SAFETY: each query matches one image created for the capture.
            let properties = unsafe {
                instance.get_physical_device_image_format_properties(
                    physical,
                    OFFSCREEN_FORMAT,
                    vk::ImageType::TYPE_2D,
                    vk::ImageTiling::OPTIMAL,
                    image_usage,
                    flags,
                )
            }?;
            if properties.max_array_layers < count
                || properties.max_mip_levels < mips
                || properties.max_extent.width < size
                || properties.max_extent.height < size
            {
                return Err(RenderError::Unsupported("probe image limits".into()));
            }
        }
        let faces = DeviceImage::new_array_without_layer_views(
            &instance,
            &device,
            physical,
            vk::Extent2D {
                width: PREFILTER_SIZE,
                height: PREFILTER_SIZE,
            },
            OFFSCREEN_FORMAT,
            usage,
            color_mip_subresource_range(0, PREFILTER_MIPS),
            layers,
        )?;
        let cube = DeviceImage::new_cube(
            &instance,
            &device,
            physical,
            ENVIRONMENT_SIZE,
            OFFSCREEN_FORMAT,
            usage | vk::ImageUsageFlags::STORAGE,
            ENVIRONMENT_MIPS,
        )?;
        let mut target = OffscreenTarget::with_color_usage(
            &instance,
            &device,
            physical,
            EXTENT,
            self.particles.depth_layout()?,
            vk::ImageUsageFlags::TRANSFER_SRC,
        )?;
        let missing = || RenderError::InvalidState("probe capture resources unavailable");
        let mut uniforms = ViewportFrameSet::new(
            &instance,
            &device,
            physical,
            self.frame_set_layout()?,
            [
                self.shadow_image.as_ref().ok_or_else(missing)?.view,
                self.local_shadow_image.as_ref().ok_or_else(missing)?.view,
            ],
            self.shadow_sampler.ok_or_else(missing)?,
        )?;
        write_frame_ao(
            &device,
            uniforms.set,
            self.textures[WHITE_LINEAR_TEXTURE]
                .as_ref()
                .ok_or_else(missing)?
                .image
                .view,
        );
        write_frame_projectors(&device, uniforms.set, self.projector_view()?);
        for (index, probe) in probes.iter().enumerate() {
            // Своя точка отсчёта у каждого зонда: далёкий зонд видит ту же геометрию, что и зонд
            // рядом с камерой.
            let origin = probe
                .center
                .exact()
                .map_or(ViewOrigin::Absolute, ViewOrigin::around);
            let center = probe.center.in_view(origin).unwrap_or_default();
            let mut draws = capture_draws(frame, probe.key, origin);
            draws.retain(|draw| {
                material_for_draw(&self.materials, draw).is_some_and(|m| {
                    capture_draw(draw.is_static, draw.skin.is_some(), m.tree, m.alpha_mode)
                })
            });
            let (buffer, _) = self.frames[slot].write_instances(
                &instance,
                &device,
                physical,
                &self.materials,
                [draws.as_slice()],
            )?;
            let instances = InstanceRange { buffer, first: 0 };
            let decals = capture_decals(frame.decals, origin);
            let lights = capture_lights(frame.lights, frame.light_positions, frame.origin, origin);
            let mut capture = Frame {
                origin,
                decals: &decals,
                draws: &draws,
                lights: &lights,
                light_positions: &[],
                fog_volumes: &[],
                probe_draws: None,
                ribbons: RibbonFrame::default(),
                view: ViewSettings {
                    anti_aliasing: AntiAliasing::None,
                    ..Default::default()
                },
                debug_view: DebugView::Lit,
                shadow_cascades: &[],
                local_light_shadows: &[],
                particles: &[],
                reflection_probes: &[],
                overlay: &[],
                ui: &[],
                joint_palettes: &[],
                particle_step: 0.,
                reset_history: true,
                ..*frame
            };
            for face in 0..6 {
                capture.camera = face_camera(center, face);
                self.capture_face(
                    &capture,
                    slot,
                    &mut target,
                    &mut uniforms,
                    instances,
                    &cube,
                    face as u32,
                )?;
            }
            let filtered = self.filter_environment(&cube, None)?;
            self.submit_once(|cmd| copy_filtered(&device, cmd, &filtered, &faces, index as u32))?;
        }
        let env = self.environments[frame.environment.map_or(0, |e| e.id.0)]
            .as_ref()
            .ok_or_else(missing)?;
        let slots = (0..self.frames.len())
            .map(|_| {
                self.environment_bindings(&env._irradiance_map, &env._prefiltered_map, faces.view)
            })
            .collect::<Result<_, _>>()?;
        Ok(BakedProbes {
            slots,
            _faces: faces,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn capture_face(
        &mut self,
        frame: &Frame<'_>,
        slot: usize,
        target: &mut OffscreenTarget,
        uniforms: &mut ViewportFrameSet,
        instances: InstanceRange,
        cube: &DeviceImage,
        face: u32,
    ) -> Result<(), RenderError> {
        let previous_decal_views = self.decals.slots[slot].len();
        let prepared =
            prepare_frame_with_temporal(frame, EXTENT, None, None, &self.projector_slots.filled())?;
        let terrain = self.prepare_terrain_geometry(
            &[TerrainFrameSource {
                view: TemporalViewId::Screen,
                previous_foliage: self.foliage_snapshot(frame),
                frame,
                local_shadow_matrices: &[],
                local_shadow_spheres: &[],
                culling_padding: [0.; 2],
            }],
            slot,
            true,
        )?;
        let device = self.device()?;
        let frame_set = uniforms.write(
            self.instance()?,
            device,
            self.physical_device,
            &prepared.uniforms,
            &prepared.light_bytes,
            &local_shadow_matrix_bytes(&[])?,
            &prepared.cluster_bounds,
        )?;
        let (environment_set, skybox) = self.environment_set_for(frame.environment)?;
        let stats = Cell::new(DrawStats::default());
        let view_projection = multiply_4x4(frame.camera.projection, frame.camera.view);
        let temporal_plan = TemporalState::default().plan(
            temporal_key(EXTENT, EXTENT, AntiAliasing::None, 0),
            frame.origin,
            view_projection,
            true,
        );
        let missing = || RenderError::InvalidState("probe pipeline unavailable");
        let directional_image = self.shadow_image.as_ref().ok_or_else(missing)?;
        let local_image = self.local_shadow_image.as_ref().ok_or_else(missing)?;
        let shadow = ShadowPass {
            pipeline: self.shadow_pipeline.ok_or_else(missing)?,
            local_pipeline: self.local_shadow_pipeline.ok_or_else(missing)?,
            tree_pipelines: None,
            pipeline_layout: self.pipeline_layout.ok_or_else(missing)?,
            frame_set,
            environment_set,
            terrain: &terrain[0],
            meshes: &self.meshes,
            materials: &self.materials,
            draws: frame.draws,
            skin_draws: &[],
            instances,
            shadow_cascades: &[],
            local_shadow_matrices: &[],
            mesh_particles: None,
            stats: &stats,
        };
        let scene = ScenePass {
            shadow_only: None,
            pipeline: self.pipeline.ok_or_else(missing)?,
            mask_pipeline: self.mask_pipeline.ok_or_else(missing)?,
            blend_pipeline: self.blend_pipeline.ok_or_else(missing)?,
            overdraw_pipeline: self.overdraw_pipeline.ok_or_else(missing)?,
            wireframe_pipeline: None,
            tree_pipelines: None,
            cluster_pipeline: self.cluster_pipeline.ok_or_else(missing)?,
            cluster_pipeline_layout: self.cluster_pipeline_layout.ok_or_else(missing)?,
            skybox_pipeline: self.skybox_pipeline.ok_or_else(missing)?,
            pipeline_layout: shadow.pipeline_layout,
            frame_set,
            environment_set,
            skybox,
            meshes: &self.meshes,
            materials: &self.materials,
            surface_shaders: &self.surface_shaders,
            draws: frame.draws,
            skin_draws: &[],
            instances,
            view_projection,
            #[cfg(windows)]
            fsr_camera: fsr_camera_parameters(frame.camera.projection),
            culling_padding: [0.; 2],
            temporal_plan,
            camera_position: frame.camera.position,
            clear_color: frame.clear_color,
            timestamps: None,
            debug_view: DebugView::Lit,
            view: frame.view,
            post: PostFrame::new(
                &frame.view.post,
                DebugView::Lit,
                (ENVIRONMENT_SIZE, ENVIRONMENT_SIZE),
                (ENVIRONMENT_SIZE, ENVIRONMENT_SIZE),
                0,
                camera_near_far(frame.camera.projection),
                &frame.view.screen_shaders,
            ),
            bloom_pipelines: None,
            exposure_pipelines: None,
            exposure_dt_ms: 0.,
            color_lut: vk::ImageView::null(),
            reset_history: true,
            filter_pipelines: None,
            ao_pipelines: None,
            opaque_equal_pipeline: None,
            prepass_pipeline: None,
            depth_prepass: false,
            occlusion: None,
            ssr: None,
            fog: None,
            projection_scale: [1.; 2],
            particles: None,
            mesh_particles: None,
            ribbons: None,
            terrain: &terrain[0],
            stats: &stats,
        };
        let mut directional = self.shadow_layout;
        let mut local = self.local_shadow_layout;
        self.submit_once(|cmd| {
            record_scene(
                device,
                cmd,
                target,
                directional_image,
                &mut directional,
                local_image,
                &mut local,
                EXTENT,
                &shadow,
                &scene,
            );
            copy_face(device, cmd, target, cube, face);
        })?;
        // submit_once waited for this face. Keep other views in the slot intact.
        self.decals.slots[slot].truncate(previous_decal_views);
        self.shadow_layout = directional;
        self.local_shadow_layout = local;
        Ok(())
    }
}

/// Статические декали в координатах запекания.
fn capture_decals(decals: &[Decal], origin: ViewOrigin) -> Vec<Decal> {
    let place = |decal: &Decal| {
        Some(Decal {
            model: moved(decal.model, decal.position.in_view(origin)?),
            ..*decal
        })
    };
    decals
        .iter()
        .filter(|decal| decal.is_static)
        .filter_map(place)
        .collect()
}

/// Меши зонда `key` в координатах запекания: собранные для него или меши самого вида.
fn capture_draws(frame: &Frame<'_>, key: u64, origin: ViewOrigin) -> Vec<DrawCommand> {
    let place = |draw: &DrawCommand| {
        Some(DrawCommand {
            model: placement(draw.position, frame.origin, draw.model, origin)?,
            previous_model: None,
            ..*draw
        })
    };
    let Some(probe_draws) = frame.probe_draws else {
        return frame.draws.iter().filter_map(place).collect();
    };
    probe_draws
        .iter()
        .filter(|entry| entry.probe == key)
        .filter_map(|entry| place(&entry.draw))
        .collect()
}

/// Матрица меша в координатах запекания; без точной позиции она берётся из вида `from`.
fn placement(
    position: Option<WorldPoint>,
    from: ViewOrigin,
    model: [[f32; 4]; 4],
    origin: ViewOrigin,
) -> Option<[[f32; 4]; 4]> {
    let [x, y, z, _] = model[3];
    let position = position.unwrap_or_else(|| WorldPoint::from_view(from, [x, y, z]));
    Some(moved(model, position.in_view(origin)?))
}

/// Локальный свет в координатах запекания; `positions` — точные позиции по индексам `lights`.
fn capture_lights(
    lights: &[LocalLight],
    positions: &[WorldPoint],
    from: ViewOrigin,
    origin: ViewOrigin,
) -> Vec<LocalLight> {
    let place = |(index, light): (usize, &LocalLight)| {
        let mut light = *light;
        let (LocalLight::Point { position, .. } | LocalLight::Spot { position, .. }) = &mut light;
        let exact = positions
            .get(index)
            .copied()
            .unwrap_or_else(|| WorldPoint::from_view(from, *position));
        *position = exact.in_view(origin)?;
        Some(light)
    };
    lights.iter().enumerate().filter_map(place).collect()
}

fn moved(mut model: [[f32; 4]; 4], position: [f32; 3]) -> [[f32; 4]; 4] {
    model[3][..3].copy_from_slice(&position);
    model
}

fn capture_draw(is_static: bool, skin: bool, tree: bool, alpha: AlphaMode) -> bool {
    is_static && !skin && !tree && !matches!(alpha, AlphaMode::Blend)
}

// Right-handed camera. The negative scene viewport puts +Y at the top;
// the blit reverses rows to match cube_direction in prefilter.comp.
fn face_camera(position: [f32; 3], face: usize) -> FrameCamera {
    let mut view = [[0.; 4]; 4];
    let forward = face / 2;
    let sign = if face.is_multiple_of(2) { 1. } else { -1. };
    view[forward][2] = -sign;
    match forward {
        0 => {
            view[2][0] = -sign;
            view[1][1] = -1.;
        }
        1 => {
            view[0][0] = 1.;
            view[2][1] = sign;
        }
        _ => {
            view[0][0] = sign;
            view[1][1] = -1.;
        }
    }
    let [x, y, z] = [0, 1, 2].map(|axis| -(0..3).map(|i| view[i][axis] * position[i]).sum::<f32>());
    view[3] = [x, y, z, 1.];
    let near = 0.05;
    let far = 1000.;
    let z = far / (near - far);
    let projection = [
        [1., 0., 0., 0.],
        [0., 1., 0., 0.],
        [0., 0., z, -1.],
        [0., 0., near * z, 0.],
    ];
    FrameCamera {
        view,
        projection,
        position,
    }
}

fn copy_face(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    target: &mut OffscreenTarget,
    cube: &DeviceImage,
    face: u32,
) {
    use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
    let range = color_mip_subresource_range(0, ENVIRONMENT_MIPS).layer_count(6);
    if face == 0 {
        pipeline_barrier(
            device,
            cmd,
            image_layout_barrier(
                cube.image,
                L::UNDEFINED,
                L::TRANSFER_DST_OPTIMAL,
                P::NONE,
                A::NONE,
                P::TRANSFER,
                A::TRANSFER_WRITE,
                range,
            ),
        );
    }
    pipeline_barrier(
        device,
        cmd,
        image_layout_barrier(
            target.color.image,
            target.layout,
            L::TRANSFER_SRC_OPTIMAL,
            P::COLOR_ATTACHMENT_OUTPUT,
            A::COLOR_ATTACHMENT_WRITE,
            P::TRANSFER,
            A::TRANSFER_READ,
            color_subresource_range(),
        ),
    );
    target.layout = L::TRANSFER_SRC_OPTIMAL;
    let size = ENVIRONMENT_SIZE as i32;
    let region = vk::ImageBlit::default()
        .src_subresource(color_subresource_layers())
        .src_offsets([
            vk::Offset3D {
                x: 0,
                y: size,
                z: 0,
            },
            vk::Offset3D {
                x: size,
                y: 0,
                z: 1,
            },
        ])
        .dst_subresource(color_subresource_layers().base_array_layer(face))
        .dst_offsets([
            vk::Offset3D::default(),
            vk::Offset3D {
                x: size,
                y: size,
                z: 1,
            },
        ]);
    // SAFETY: equal HDR formats, transfer layouts and one in-bounds face.
    unsafe {
        device.cmd_blit_image(
            cmd,
            target.color.image,
            L::TRANSFER_SRC_OPTIMAL,
            cube.image,
            L::TRANSFER_DST_OPTIMAL,
            &[region],
            vk::Filter::NEAREST,
        );
    }
    if face == 5 {
        pipeline_barrier(
            device,
            cmd,
            image_layout_barrier(
                cube.image,
                L::TRANSFER_DST_OPTIMAL,
                L::GENERAL,
                P::TRANSFER,
                A::TRANSFER_WRITE,
                P::COMPUTE_SHADER,
                A::SHADER_SAMPLED_READ | A::SHADER_STORAGE_WRITE,
                range,
            ),
        );
    }
}

fn copy_filtered(
    device: &ash::Device,
    cmd: vk::CommandBuffer,
    filtered: &DeviceImage,
    faces: &DeviceImage,
    index: u32,
) {
    use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
    let source = color_mip_subresource_range(0, PREFILTER_MIPS).layer_count(6);
    let dst = source.base_array_layer(index * 6);
    pipeline_barrier(
        device,
        cmd,
        image_layout_barrier(
            filtered.image,
            L::SHADER_READ_ONLY_OPTIMAL,
            L::TRANSFER_SRC_OPTIMAL,
            P::COMPUTE_SHADER,
            A::SHADER_STORAGE_WRITE,
            P::TRANSFER,
            A::TRANSFER_READ,
            source,
        ),
    );
    pipeline_barrier(
        device,
        cmd,
        image_layout_barrier(
            faces.image,
            L::UNDEFINED,
            L::TRANSFER_DST_OPTIMAL,
            P::NONE,
            A::NONE,
            P::TRANSFER,
            A::TRANSFER_WRITE,
            dst,
        ),
    );
    for level in 0..PREFILTER_MIPS {
        let size = PREFILTER_SIZE >> level;
        let layers = color_subresource_layers().layer_count(6).mip_level(level);
        let region = vk::ImageCopy::default()
            .src_subresource(layers)
            .dst_subresource(layers.base_array_layer(index * 6))
            .extent(vk::Extent3D {
                width: size,
                height: size,
                depth: 1,
            });
        // SAFETY: each mip contains six matching faces at the destination slot.
        unsafe {
            device.cmd_copy_image(
                cmd,
                filtered.image,
                L::TRANSFER_SRC_OPTIMAL,
                faces.image,
                L::TRANSFER_DST_OPTIMAL,
                &[region],
            );
        }
    }
    pipeline_barrier(
        device,
        cmd,
        image_layout_barrier(
            faces.image,
            L::TRANSFER_DST_OPTIMAL,
            L::SHADER_READ_ONLY_OPTIMAL,
            P::TRANSFER,
            A::TRANSFER_WRITE,
            P::FRAGMENT_SHADER,
            A::SHADER_SAMPLED_READ,
            dst,
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Зонд за 10 000 км собирает меши и свет вокруг себя, а не вокруг камеры.
    #[test]
    fn capture_places_inputs_around_the_probe_and_drops_unplaceable_ones() {
        let far = WorldPoint::from_meters([1e7, 0.0, 0.0]);
        let origin = ViewOrigin::around(far.exact().unwrap());
        let center = far.in_view(origin).unwrap();
        let near = far.translated([0.01, 0.0, 0.0]);
        let lost = WorldPoint::from_meters([1e20, 0.0, 0.0]);
        let lights = [LocalLight::Point {
            position: [0.0; 3],
            color_intensity: [1.0; 3],
            range: 5.0,
        }; 2];
        let lights = capture_lights(&lights, &[far, lost], ViewOrigin::Absolute, origin);
        let [LocalLight::Point { position, .. }] = lights[..] else {
            panic!("в запекании должен остаться один источник");
        };
        assert_eq!(position, center);

        let view = ViewOrigin::around(far.translated([4096.0, 0.0, 0.0]).exact().unwrap());
        let placed = |position: WorldPoint| {
            placement(Some(position), view, IDENTITY_MATRIX, origin).map(|model| model[3][0])
        };
        assert!((placed(near).unwrap() - center[0] - 0.01).abs() < 1e-4);
        assert_eq!(placed(lost), None);
        // Без точной позиции берутся координаты вида камеры.
        let seen = placement(None, view, IDENTITY_MATRIX, origin).unwrap();
        assert_eq!(seen[3][0], 4096.0);
    }

    fn probe(key: u64) -> ReflectionProbe {
        ReflectionProbe {
            scene: 1,
            key,
            center: WorldPoint::from_meters([2., 3., 4.]),
            axes: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            half_extents: [2.; 3],
            sphere: key == 1,
            blend_distance: 0.5,
        }
    }

    #[test]
    fn capture_axes_match_prefilter_after_row_reversal() {
        let center = [7., -4., 2.];
        let (u, v) = (0.25, -0.5);
        for (face, ray) in [
            [1., -v, -u],
            [-1., -v, u],
            [u, 1., v],
            [u, -1., -v],
            [u, -v, 1.],
            [-u, -v, -1.],
        ]
        .into_iter()
        .enumerate()
        {
            let camera = face_camera(center, face);
            let m = camera.view;
            let point: [f32; 3] = std::array::from_fn(|i| ray[i] + center[i]);
            let view: [f32; 3] =
                std::array::from_fn(|i| m[3][i] + (0..3).map(|j| m[j][i] * point[j]).sum::<f32>());
            assert_eq!(view, [u, v, -1.]);
            assert!(camera_cluster_bounds(camera.projection).is_ok());
        }
    }

    #[test]
    fn static_decals_keep_input_order_across_capture_faces() {
        let d = Decal {
            model: IDENTITY_MATRIX,
            position: WorldPoint::default(),
            size: [1.; 3],
            base_color: [1.; 3],
            texture: None,
            texture_scale: 1.,
            layer_mask: u32::MAX,
            is_static: true,
        };
        let mut offscreen = d;
        offscreen.model[3][0] = 500.;
        offscreen.position = WorldPoint::from_meters([500., 0., 0.]);
        let moving = Decal {
            is_static: false,
            ..d
        };
        assert_eq!(
            capture_decals(&[offscreen, moving, d], ViewOrigin::Absolute),
            [offscreen, d]
        );
    }

    #[test]
    fn captures_fixed_opaque_and_mask_only() {
        assert!(capture_draw(true, false, false, AlphaMode::Opaque));
        assert!(capture_draw(
            true,
            false,
            false,
            AlphaMode::Mask { cutoff: 0.4 }
        ));
        assert!(!capture_draw(true, false, false, AlphaMode::Blend));
        assert!(!capture_draw(false, false, false, AlphaMode::Opaque));
        assert!(!capture_draw(true, true, false, AlphaMode::Opaque));
        assert!(!capture_draw(true, false, true, AlphaMode::Opaque));
    }

    #[test]
    fn sorted_budget_and_std140_slots_match_face_groups() {
        let probes: Vec<_> = (1..=11).rev().map(probe).collect();
        let slots = selected(&probes);
        assert_eq!(slots, (1..=8).map(probe).collect::<Vec<_>>());
        let packed = probe_table(&slots, ViewOrigin::Absolute);
        let words: Vec<_> = packed
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(f32::from_ne_bytes)
            .collect();
        assert_eq!(words.len(), 4 + 8 * 16);
        assert_eq!(words[0], 8.);
        assert_eq!(&words[4..8], &[2., 3., 4., 0.5]);
        assert_eq!(words[11], -2.);
        assert_eq!(words[27], 2.);
        assert!(
            probe_table(&[], ViewOrigin::Absolute)
                .iter()
                .all(|byte| *byte == 0)
        );
    }

    #[test]
    fn same_handle_in_another_scene_or_view_cannot_reuse_a_capture() {
        let state = ProbeView {
            probes: vec![probe(1)],
            ..Default::default()
        };
        assert!(state.compatible(&[probe(1)], None));
        let mut other = probe(1);
        other.scene = 2;
        assert!(!state.compatible(&[other], None));
        let mut moved = probe(1);
        // Сдвиг на 1 см на 10 000 км от нуля меняет зонд, хотя f32 его не различает.
        moved.center = moved.center.translated([0.01, 0., 0.]);
        assert!(!state.compatible(&[moved], None));
        assert!(!state.compatible(&[], None));
        let mut cache = ProbeCache::default();
        cache.views.insert(view_id(Some(ViewportId(1))), state);
        assert!(!cache.views.contains_key(&view_id(Some(ViewportId(2)))));
        assert!(!cache.views.contains_key(&view_id(None)));
    }
}
