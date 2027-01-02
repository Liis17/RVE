//! Сборка `FrameSnapshot`: история движения, анимация, свет, окружение и постобработка.

use super::*;

#[derive(Default)]
pub(crate) struct MotionHistory {
    pub(crate) active_camera: Option<ObjectHandle>,
    pub(crate) previous_models: HashMap<ObjectHandle, PlacedModel>,
}

impl MotionHistory {
    pub(crate) fn previous_model(
        &self,
        object: ObjectHandle,
        camera_changed: bool,
        origin: ViewOrigin,
    ) -> Option<[[f32; 4]; 4]> {
        if camera_changed {
            None
        } else {
            self.previous_models.get(&object)?.in_view(origin)
        }
    }

    pub(crate) fn prepare(&self, snapshot: &mut FrameSnapshot) {
        let camera_changed = self
            .active_camera
            .is_some_and(|previous| previous != snapshot.active_camera);
        snapshot.reset_history = camera_changed;
        for (object, motion) in &snapshot.object_motion {
            let previous_model = self.previous_model(*object, camera_changed, snapshot.origin);
            for draw in &mut snapshot.draws[motion.draw_range.clone()] {
                draw.previous_model = previous_model;
            }
        }
    }

    pub(crate) fn submitted(&mut self, snapshot: &FrameSnapshot) {
        self.previous_models.clear();
        for (object, motion) in &snapshot.object_motion {
            self.previous_models.insert(*object, motion.placed);
        }
        self.active_camera = Some(snapshot.active_camera);
    }
}

/// Включённые проходы камеры, для которых создан GPU-шейдер, в порядке файла сцены. Шейдер без
/// созданного ресурса (ошибка загрузки) пропускается; остальные сохраняют порядок и стадию.
pub(crate) fn enabled_screen_passes<T: Copy>(
    shaders: &[engine_scene::ScreenShaderRef],
    ids: &HashMap<String, T>,
) -> [Option<(
    T,
    engine_render::ScreenShaderStage,
    [f32; engine_render::SCREEN_SHADER_PARAM_COUNT],
)>; engine_render::SCREEN_SHADER_MAX_PASSES] {
    let mut passes = [None; engine_render::SCREEN_SHADER_MAX_PASSES];
    let known = shaders
        .iter()
        .filter(|shader| shader.enabled)
        .filter_map(|shader| Some((ids.get(shader.shader.as_str())?, shader)));
    for (slot, (id, shader)) in known.take(passes.len()).enumerate() {
        let mut params = [0.0_f32; engine_render::SCREEN_SHADER_PARAM_COUNT];
        for (value, parameter) in params.iter_mut().zip(&shader.params) {
            *value = *parameter;
        }
        let stage = match shader.stage {
            engine_scene::ScreenShaderStage::BeforePost => {
                engine_render::ScreenShaderStage::BeforePost
            }
            engine_scene::ScreenShaderStage::AfterPost => {
                engine_render::ScreenShaderStage::AfterPost
            }
        };
        passes[slot] = Some((*id, stage, params));
    }
    passes
}

/// Экранные шейдеры вида для кадра; время задаёт вызывающий код.
pub(crate) fn screen_shader_view(
    shaders: &[engine_scene::ScreenShaderRef],
    ids: &HashMap<String, engine_render::ScreenShaderId>,
) -> engine_render::ScreenShaders {
    let mut view = engine_render::ScreenShaders::default();
    for (target, pass) in view
        .passes
        .iter_mut()
        .zip(enabled_screen_passes(shaders, ids))
    {
        *target = pass.map(|(shader, stage, params)| engine_render::ScreenShaderPass {
            shader,
            stage,
            params,
        });
    }
    view
}

/// LUT активной камеры по пути из её постобработки; ключи таблицы — канонические пути без
/// ведущего `/`, поэтому поиск не выделяет память.
pub(crate) fn scene_color_lut(
    post: &PostProcessSettings,
    luts: &HashMap<String, ColorLutId>,
) -> Option<ColorLutId> {
    let path = post.color_grading.lut.as_deref()?;
    luts.get(path.strip_prefix('/').unwrap_or(path)).copied()
}

/// Входы запекания зондов на потоке скриптов: меши с уровнем детализации от центра каждого зонда.
/// Собираются, только когда render thread собирается печь.
#[derive(Default)]
pub(crate) struct ProbeInputs {
    decals: ProbeDecals,
    /// Статические приёмники декалей кадра до отсечения игровой камерой; пусто без статических
    /// декалей.
    receivers: Vec<(ObjectHandle, u8)>,
    /// Номер набора статических входов и номер, уже отправленный вместе с мешами.
    revision: u64,
    published: u64,
    wanted: Arc<AtomicBool>,
}

impl ProbeInputs {
    /// Меши для зондов кадра `scene`; `None` — запекание не ожидается.
    pub(crate) fn collect(
        &mut self,
        scene: &engine_scene::SceneFrame,
        world: &World,
        gpu_scene: &GpuSceneTable,
    ) -> Option<Vec<ProbeDraw>> {
        self.receivers.clear();
        if !scene.reflection_probes.is_empty() && scene.decals.iter().any(|decal| decal.is_static) {
            self.receivers.extend(
                scene
                    .meshes
                    .iter()
                    .filter(|mesh| {
                        world.is_static(mesh.object) == Some(true)
                            && gpu_scene.by_object.contains_key(&mesh.object)
                            && !gpu_scene.skin_instances.contains_key(&mesh.object)
                    })
                    .map(|mesh| (mesh.object, mesh.layer)),
            );
        }
        if scene.reflection_probes.is_empty()
            || !(self.wanted.load(Ordering::Acquire) || self.revision != self.published)
        {
            return None;
        }
        self.published = self.revision;
        Some(probe_draws(scene, world, gpu_scene))
    }

    /// Отмечает изменение статических входов: меши для него уйдут со следующим снимком.
    pub(crate) fn finish(&mut self, snapshot: &mut FrameSnapshot) {
        if !snapshot.reflection_probes.is_empty() && self.decals.changed(snapshot, &self.receivers)
        {
            self.revision += 1;
        }
        snapshot.probe_revision = self.published;
        snapshot.probe_wanted = Arc::clone(&self.wanted);
    }
}

/// Статические меши сцены для каждого зонда. Уровень детализации выбирается от центра зонда, поэтому
/// запечённая картина не зависит от того, где стоит камера игры.
pub(crate) fn probe_draws(
    scene: &engine_scene::SceneFrame,
    world: &World,
    gpu_scene: &GpuSceneTable,
) -> Vec<ProbeDraw> {
    let mut draws = Vec::new();
    for probe in &scene.reflection_probes {
        let origin = probe
            .position
            .exact()
            .map_or(ViewOrigin::Absolute, ViewOrigin::around);
        let Some(center) = probe.position.in_view(origin) else {
            continue;
        };
        let eye = ViewEye {
            origin,
            position: Vec3::from_array(center),
        };
        let key = engine_scene_render::reflection_probe(probe).key;
        let mut lod = LodSelector::default();
        for instance in &scene.meshes {
            if world.is_static(instance.object) != Some(true) {
                continue;
            }
            let Some(levels) = gpu_scene.by_object.get(&instance.object) else {
                continue;
            };
            let source = gpu_scene.material_sources.get(&instance.object);
            let sphere = source.and_then(|model| model.sphere);
            let Some((lod_level, meshes)) = selected_level(
                &mut lod,
                world,
                instance.object,
                sphere,
                eye,
                PROBE_FACE_FOV,
                levels,
            ) else {
                continue;
            };
            let mesh_lod = source.map_or(0, |model| {
                lod.select_embedded(
                    world,
                    instance.object,
                    sphere,
                    eye,
                    PROBE_FACE_FOV,
                    &model.lod_thresholds,
                )
            });
            draws.extend(meshes.iter().map(|&(mesh, material)| ProbeDraw {
                probe: key,
                draw: DrawCommand {
                    position: Some(instance.position),
                    layer: instance.layer,
                    is_static: true,
                    wetness: instance.wetness,
                    ripple_strength: instance.ripple_strength,
                    mesh,
                    material: Some(material),
                    model: instance.model.to_cols_array_2d(),
                    previous_model: None,
                    mesh_lod,
                    lod_level: lod_level.max(mesh_lod),
                    casts_shadow: true,
                    skin: None,
                },
            }));
        }
    }
    draws
}

/// Угол грани куба зонда.
const PROBE_FACE_FOV: f32 = std::f32::consts::FRAC_PI_2;

/// Собирает снимок кадра, уже переведённого в координаты вида.
pub(crate) fn make_snapshot(
    scene: engine_scene::SceneFrame,
    world: &World,
    gpu_scene: &GpuSceneTable,
    animation: &AnimationBridge,
    lod: &mut LodSelector,
    fog_quality: engine_scene::FogQuality,
) -> Result<FrameSnapshot, String> {
    let terrains = map_terrain_frames(
        scene.terrains.iter().map(|instance| {
            (
                instance.path.as_str(),
                instance.position,
                instance.casts_shadow,
                instance.layer,
            )
        }),
        |path| gpu_scene.terrains.get(path).map(|(_, id)| *id),
        |id, origin, casts_shadow, layer| engine_render::TerrainFrame {
            compressed_preview: false,
            id,
            origin,
            casts_shadow,
            layer,
        },
    );
    let mut leaf_collisions = terrains
        .iter()
        .any(|frame| gpu_scene.leaf_collision_terrains.contains(&frame.id));
    let mut draws = Vec::new();
    let mut joint_palettes = Vec::new();
    let mut spawned_skins = Vec::new();
    let mut shadow_only = Vec::new();
    let first_person_head = engine_scene_render::character::first_person_head(world);
    let camera_position = scene.camera.position;
    let eye = ViewEye {
        origin: scene.origin,
        position: camera_position,
    };
    let fov_narrow = scene.camera.fov_narrow;
    let mut object_motion = HashMap::new();
    for instance in scene.meshes {
        let Some(levels) = gpu_scene.by_object.get(&instance.object) else {
            continue;
        };
        let source = gpu_scene.material_sources.get(&instance.object);
        let Some((lod_level, meshes)) = selected_level(
            lod,
            world,
            instance.object,
            source.and_then(|model| model.sphere),
            eye,
            fov_narrow,
            levels,
        ) else {
            continue;
        };
        let mesh_lod = source.map_or(0, |m| {
            lod.select_embedded(
                world,
                instance.object,
                m.sphere,
                eye,
                fov_narrow,
                &m.lod_thresholds,
            )
        });
        if !leaf_collisions
            && source.is_some_and(|model| {
                model
                    .leaf_collision_levels
                    .contains(&usize::from(lod_level))
            })
        {
            leaf_collisions = engine_scene_render::leaves::in_range(
                camera_position,
                instance.model.w_axis.truncate(),
            );
        }
        let model = instance.model.to_cols_array_2d();
        let draw_start = draws.len();
        // Анимируемый объект рисуется экземплярами skinning выбранного уровня, пока у моста есть
        // палитра; иначе — bind-pose мешем без скиннинга.
        let palette = gpu_scene
            .skin_instances
            .get(&instance.object)
            .and_then(|skins| skins.get(usize::from(lod_level)))
            .filter(|skin| !skin.instances.is_empty())
            .zip(animation.palette(instance.object))
            .and_then(|(skin, palette)| {
                let palette = level_palette(skin.remap.as_deref(), palette)?;
                joint_palettes.push(palette);
                Some((&skin.instances, (joint_palettes.len() - 1) as u32))
            });
        // Для префаба SkinId существует только на render thread. Снимок несёт индекс
        // draw и уже переведённую палитру конкретного экземпляра.
        let plan = source.and_then(|model| model.skin.as_ref());
        let level = plan.and_then(|plan| plan.levels.get(usize::from(lod_level)));
        if let (Some(head), Some(level)) = (first_person_head, level)
            && let Some(object) = world.object(instance.object)
        {
            level.parts.append_shadow_only(
                object,
                head,
                || animation.remapped_subtree(instance.object, head.1, level.remap.as_deref()),
                draw_start,
                &mut shadow_only,
            );
        }
        if !gpu_scene.skin_instances.contains_key(&instance.object)
            && let (Some(plan), Some(level)) = (plan, level)
            && !level.parts.skinned.is_empty()
            && let Some(base) = animation.palette(instance.object)
            && base.len() == plan.joints
            && let Some(palette) = level_palette(level.remap.as_deref(), base)
        {
            let palette_index = joint_palettes.len() as u32;
            joint_palettes.push(palette);
            for (index, (&skinned, _)) in level.parts.skinned.iter().zip(meshes).enumerate() {
                if skinned {
                    spawned_skins.push(SpawnSkin {
                        object: instance.object,
                        draw: draw_start + index,
                        palette: palette_index,
                    });
                }
            }
        }
        for (index, (mesh, material)) in meshes.iter().enumerate() {
            let skin = palette.and_then(|(instances, palette)| {
                instances
                    .get(index)
                    .and_then(Option::as_ref)
                    .map(|&instance| SkinBinding { instance, palette })
            });
            draws.push(DrawCommand {
                position: Some(instance.position),
                layer: instance.layer,
                is_static: world.is_static(instance.object).unwrap_or(false),
                wetness: instance.wetness,
                ripple_strength: instance.ripple_strength,
                mesh: *mesh,
                material: Some(*material),
                model,
                previous_model: None,
                mesh_lod,
                lod_level: lod_level.max(mesh_lod),
                casts_shadow: true,
                skin,
            });
        }
        if draw_start != draws.len() {
            object_motion.insert(
                instance.object,
                ObjectMotion {
                    placed: PlacedModel {
                        position: instance.position,
                        model,
                    },
                    draw_range: draw_start..draws.len(),
                },
            );
        }
    }
    let environment = resolve_environment_snapshot(scene.environment.as_ref(), gpu_scene)?;
    let (local_lights, local_light_shadows) =
        render_local_lights(&scene.local_lights, &gpu_scene.projectors);
    let projector_videos = video_requests(&scene.local_lights, world);
    let particles = scene
        .particle_emitters
        .iter()
        .map(|instance| ParticleSnapshot {
            object: instance.object,
            position: instance.position,
            transform: instance.model.to_cols_array_2d(),
            emitting: instance.emitting,
            mesh: instance
                .mesh
                .as_ref()
                .map(|mesh| particle_mesh_frame(gpu_scene, instance.object, mesh)),
        })
        .collect();
    let fog_volumes = scene
        .fog_volumes
        .iter()
        .filter_map(|instance| fog_volume(instance, fog_quality))
        .collect();
    Ok(FrameSnapshot {
        sequence: 0,
        origin: scene.origin,
        taken: Arc::default(),
        camera: scene.camera,
        active_camera: world.active_camera(),
        view: scene.view,
        color_lut: scene_color_lut(&scene.post_process, &gpu_scene.color_luts),
        post_process: scene.post_process,
        screen_shaders: screen_shader_view(&scene.screen_shaders, &gpu_scene.screen_shaders),
        reset_history: false,
        light: scene.light,
        local_lights,
        local_light_shadows,
        local_light_positions: scene.local_light_positions,
        projector_videos,
        environment,
        draws,
        particles,
        fog_volumes,
        decals: scene
            .decals
            .iter()
            .filter_map(|instance| {
                let material = gpu_scene.decals.get(&instance.object)?;
                Some(engine_scene_render::decal(instance, *material))
            })
            .collect(),
        reflection_probes: scene
            .reflection_probes
            .iter()
            .map(engine_scene_render::reflection_probe)
            .collect(),
        probe_draws: None,
        probe_revision: 0,
        probe_wanted: Arc::default(),
        terrain_output: None,
        terrains,
        leaf_obstacles: if leaf_collisions {
            engine_scene_render::leaves::obstacles(world)
        } else {
            Vec::new()
        },
        particle_commands: ParticleCommandQueue::default(),
        sim_time: 0.0,
        wind: engine_scene_render::scene_wind(world.wind()),
        joint_palettes,
        spawned_skins,
        shadow_only: (!shadow_only.is_empty()).then(|| (0, shadow_only.into())),
        ui: empty_paint(),
        ribbons: Arc::default(),
        object_motion,
    })
}

fn map_terrain_frames<'a, R: Copy, T>(
    instances: impl IntoIterator<Item = (&'a str, WorldPoint, bool, u8)>,
    mut get_resource: impl FnMut(&str) -> Option<R>,
    mut make_frame: impl FnMut(R, WorldPoint, bool, u8) -> T,
) -> Vec<T> {
    instances
        .into_iter()
        .filter_map(|(path, origin, casts_shadow, layer)| {
            get_resource(path).map(|id| make_frame(id, origin, casts_shadow, layer))
        })
        .collect()
}

/// Палитры кадра как срезы для `Frame::joint_palettes`.
pub(crate) fn palette_refs(snapshot: &FrameSnapshot) -> Vec<&[[[f32; 4]; 4]]> {
    snapshot.joint_palettes.iter().map(Vec::as_slice).collect()
}

/// Мост анимации для потока скриптов: модели и клипы берутся из GPU-таблицы.
pub(crate) fn build_animation(world: &World, gpu_scene: &GpuSceneTable) -> AnimationBridge {
    let mut animation = AnimationBridge::default();
    sync_animation(world, gpu_scene, &mut animation);
    log_animation_warnings(&mut animation);
    animation
}

pub(crate) fn sync_animation(
    world: &World,
    gpu_scene: &GpuSceneTable,
    animation: &mut AnimationBridge,
) {
    animation.sync_spawned(
        world,
        |path| {
            gpu_scene
                .animation_models
                .get(path.as_str())
                .or_else(|| {
                    gpu_scene
                        .heavy_animations
                        .values()
                        .find_map(|a| a.models.get(path.as_str()))
                })
                .cloned()
                .ok_or_else(|| format!("модель {} не подготовлена для анимации", path.as_str()))
        },
        |path| {
            gpu_scene
                .animation_clips
                .get(path.as_str())
                .or_else(|| {
                    gpu_scene
                        .heavy_animations
                        .values()
                        .find_map(|a| a.clips.get(path.as_str()))
                })
                .cloned()
                .ok_or_else(|| format!("клип {} не загружен", path.as_str()))
        },
    );
}

/// Убирает skinning у объектов, чья палитра моста не совпала с числом костей меша: такой объект
/// рисуется статично и не валит кадр. Экземпляры остаются у renderer до его завершения.
pub(crate) fn drop_mismatched_skins(
    world: &World,
    gpu_scene: &mut GpuSceneTable,
    animation: &AnimationBridge,
) -> Vec<ObjectHandle> {
    let mut mismatched: Vec<ObjectHandle> = gpu_scene
        .joint_counts
        .iter()
        .filter(|(object, joints)| {
            animation
                .joint_count(**object)
                .is_some_and(|count| count != **joints as usize)
        })
        .map(|(object, _)| *object)
        .collect();
    mismatched.sort_by_key(|object| object.index());
    for object in &mismatched {
        gpu_scene.skin_instances.remove(object);
        let id = world.object(*object).map_or_else(
            || format!("объект #{}", object.index()),
            |item| item.id.clone(),
        );
        log::warn!(
            "[animation] {id}: число костей палитры не совпадает с мешем; объект рисуется без скиннинга"
        );
    }
    mismatched
}

pub(crate) fn log_animation_warnings(animation: &mut AnimationBridge) {
    for warning in animation.take_warnings() {
        log::warn!("[animation] {warning}");
    }
}

/// Время для `rve.time` экранных шейдеров: остаток от 3600 считается в f64, иначе после долгой
/// игры f32 округляет дробную часть секунд.
pub(crate) fn screen_shader_time(sim_time: f64) -> f32 {
    sim_time.rem_euclid(3600.0) as f32
}

/// Убирает из кадра проекторы без готовой картинки. Возвращает предупреждения об объектах, о
/// которых ещё не сообщалось.
pub(crate) fn drop_dark_projectors(
    scene: &mut engine_scene::SceneFrame,
    world: &World,
    images: &ProjectorImages,
    reported: &mut HashSet<ObjectHandle>,
) -> Vec<String> {
    engine_scene_render::drop_dark_projectors(scene, images)
        .into_iter()
        .filter(|object| reported.insert(*object))
        .filter_map(|object| {
            let object = world.object(object)?;
            let image = object.projector.as_ref()?.image.as_ref()?;
            Some(format!(
                "{}: картинка проектора /{image} не загружена, источник не светит",
                object.id
            ))
        })
        .collect()
}

pub(crate) fn render_local_lights(
    states: &[LocalLightState],
    images: &ProjectorImages,
) -> (Vec<LocalLight>, Vec<LocalLightShadow>) {
    let mut lights = Vec::with_capacity(states.len());
    let mut shadows = Vec::new();
    for (light_index, state) in states.iter().enumerate() {
        match *state {
            LocalLightState::Point {
                position,
                color,
                intensity,
                range,
                shadows: casts_shadow,
            } => {
                lights.push(LocalLight::Point {
                    position,
                    color_intensity: color.map(|component| {
                        (f64::from(component) * f64::from(intensity)).min(f64::from(f32::MAX))
                            as f32
                    }),
                    range,
                });
                if casts_shadow
                    && let Some(matrices) =
                        point_shadow_view_projections(Vec3::from_array(position), range)
                {
                    shadows.push(LocalLightShadow {
                        light_index,
                        matrices: LocalLightShadowMatrices::Point {
                            matrices: matrices.map(|matrix| matrix.to_cols_array_2d()),
                        },
                    });
                }
            }
            LocalLightState::Spot {
                position,
                direction,
                color,
                intensity,
                range,
                inner_angle_deg,
                outer_angle_deg,
                shadows: casts_shadow,
                projector,
            } => {
                lights.push(LocalLight::Spot {
                    position,
                    direction,
                    color_intensity: color.map(|component| {
                        (f64::from(component) * f64::from(intensity)).min(f64::from(f32::MAX))
                            as f32
                    }),
                    range,
                    cos_inner_angle: inner_angle_deg.to_radians().cos().max(0.0),
                    cos_outer_angle: outer_angle_deg.to_radians().cos().max(0.0),
                    projector: projector
                        .map(|state| engine_scene_render::spot_projector(state, images)),
                });
                if casts_shadow
                    && let Some(matrix) = spot_shadow_view_projection(
                        Vec3::from_array(position),
                        Vec3::from_array(direction),
                        inner_angle_deg,
                        outer_angle_deg,
                        range,
                    )
                {
                    shadows.push(LocalLightShadow {
                        light_index,
                        matrices: LocalLightShadowMatrices::Spot {
                            matrix: matrix.to_cols_array_2d(),
                        },
                    });
                }
            }
        }
    }
    (lights, shadows)
}

pub(crate) fn resolve_environment_snapshot(
    state: Option<&EnvironmentState>,
    gpu_scene: &GpuSceneTable,
) -> Result<Option<SceneEnvironmentSnapshot>, String> {
    let Some(state) = state else {
        return Ok(None);
    };
    let component = &state.component;
    let (key, source) = match (&component.hdr, component.procedural) {
        (Some(path), None) => {
            let path = path.as_str().to_owned();
            let source = gpu_scene
                .environments
                .get(&path)
                .cloned()
                .ok_or_else(|| format!("не загружены HDR данные окружения {path}"))?;
            (
                EnvironmentCacheKey::Hdr(path.clone()),
                EnvironmentSnapshotSource::Hdr(source),
            )
        }
        (None, Some(procedural)) => {
            let world_sun = state.sun_direction.unwrap_or([0.0, 1.0, 0.0]);
            let world_sun = Vec3::from_array(world_sun).normalize_or_zero();
            let rotation = Mat3::from_cols_array_2d(&state.rotation);
            let local_sun = (rotation.transpose() * world_sun).normalize_or_zero();
            let sky = ProceduralSky {
                zenith_color: procedural.zenith_color,
                horizon_color: procedural.horizon_color,
                ground_color: procedural.ground_color,
                sun_size_deg: procedural.sun_size_deg,
                sun_intensity: procedural.sun_intensity,
                sun_direction: local_sun.to_array(),
            };
            (
                procedural_environment_key(sky),
                EnvironmentSnapshotSource::Procedural(sky),
            )
        }
        _ => return Err("окружение должно иметь ровно один источник".to_owned()),
    };
    Ok(Some(SceneEnvironmentSnapshot {
        key,
        source,
        intensity: component.intensity,
        rotation: state.rotation,
        skybox: component.skybox,
    }))
}

pub(crate) fn procedural_environment_key(sky: ProceduralSky) -> EnvironmentCacheKey {
    let colors_and_sun = [
        sky.zenith_color[0].to_bits(),
        sky.zenith_color[1].to_bits(),
        sky.zenith_color[2].to_bits(),
        sky.horizon_color[0].to_bits(),
        sky.horizon_color[1].to_bits(),
        sky.horizon_color[2].to_bits(),
        sky.ground_color[0].to_bits(),
        sky.ground_color[1].to_bits(),
        sky.ground_color[2].to_bits(),
        sky.sun_size_deg.to_bits(),
        sky.sun_intensity.to_bits(),
    ];
    let sun_direction = sky
        .sun_direction
        .map(|value| (value * 4096.0).round() as i32);
    EnvironmentCacheKey::Procedural {
        colors_and_sun,
        sun_direction,
    }
}

pub(crate) fn selected_level<'a, T>(
    lod: &mut LodSelector,
    world: &World,
    object: ObjectHandle,
    sphere: Option<LodSphere>,
    eye: ViewEye,
    fov_narrow: f32,
    levels: &'a [T],
) -> Option<(u8, &'a T)> {
    let level = lod.select(world, object, sphere, eye, fov_narrow)?;
    Some((level.try_into().ok()?, levels.get(level)?))
}

/// Палитра уровня LOD из палитры моста: уровень 0 берёт её как есть, остальные — через перевод
/// на свой скелет. `None` — длина палитры не совпала со скелетом перевода.
pub(crate) fn level_palette(
    remap: Option<&PaletteRemap>,
    palette: &[[[f32; 4]; 4]],
) -> Option<Vec<[[f32; 4]; 4]>> {
    let Some(remap) = remap else {
        return Some(palette.to_vec());
    };
    let mut out = Vec::with_capacity(remap.joint_count());
    remap.apply(palette, &mut out).then_some(out)
}

/// Переводит постобработку камеры в настройки renderer.
///
/// Выключенная экспозиция становится ручной с EV 0, выключенный tonemapping — `None`. Выключенные
/// эффекты сохраняют параметры, но renderer их не выполняет, поэтому `enabled = false` совпадает
/// с тождественным преобразованием.
pub fn render_post_process(post: &PostProcessSettings, lut: Option<ColorLutId>) -> PostProcess {
    let exposure = if post.exposure.enabled {
        Exposure {
            mode: match post.exposure.mode {
                engine_scene::ExposureMode::Manual => engine_render::ExposureMode::Manual,
                engine_scene::ExposureMode::Auto => engine_render::ExposureMode::Auto,
            },
            ev: post.exposure.ev,
            min_ev: post.exposure.min_ev,
            max_ev: post.exposure.max_ev,
            speed_up: post.exposure.speed_up,
            speed_down: post.exposure.speed_down,
            low_percent: post.exposure.low_percent,
            high_percent: post.exposure.high_percent,
        }
    } else {
        Exposure::default()
    };
    let tonemapper = if post.tonemapping.enabled {
        match post.tonemapping.tonemapper {
            Tonemapper::Aces => RenderTonemapper::Aces,
            Tonemapper::Neutral => RenderTonemapper::Neutral,
            Tonemapper::None => RenderTonemapper::None,
        }
    } else {
        RenderTonemapper::None
    };
    let quality = match post.ambient_occlusion.quality {
        engine_scene::AmbientOcclusionQuality::Low => engine_render::AmbientOcclusionQuality::Low,
        engine_scene::AmbientOcclusionQuality::Medium => {
            engine_render::AmbientOcclusionQuality::Medium
        }
        engine_scene::AmbientOcclusionQuality::High => engine_render::AmbientOcclusionQuality::High,
    };
    let bloom = post.bloom;
    let ao = post.ambient_occlusion;
    let grading = &post.color_grading;
    let vignette = post.vignette;
    let aberration = post.chromatic_aberration;
    let grain = post.film_grain;
    let dof = post.depth_of_field;
    let motion = post.motion_blur;
    PostProcess {
        exposure,
        tonemapper,
        bloom: engine_render::Bloom {
            enabled: bloom.enabled,
            intensity: bloom.intensity,
            threshold: bloom.threshold,
            knee: bloom.knee,
            scatter: bloom.scatter,
            tint: bloom.tint,
        },
        ambient_occlusion: engine_render::AmbientOcclusion {
            enabled: ao.enabled,
            radius: ao.radius,
            intensity: ao.intensity,
            falloff: ao.falloff,
            quality,
        },
        color_grading: engine_render::ColorGrading {
            enabled: grading.enabled,
            temperature: grading.temperature,
            tint: grading.tint,
            contrast: grading.contrast,
            saturation: grading.saturation,
            lift: grading.lift,
            gamma: grading.gamma,
            gain: grading.gain,
            lut,
            lut_intensity: grading.lut_intensity,
        },
        vignette: engine_render::Vignette {
            enabled: vignette.enabled,
            intensity: vignette.intensity,
            smoothness: vignette.smoothness,
            roundness: vignette.roundness,
            color: vignette.color,
        },
        chromatic_aberration: engine_render::ChromaticAberration {
            enabled: aberration.enabled,
            intensity: aberration.intensity,
        },
        film_grain: engine_render::FilmGrain {
            enabled: grain.enabled,
            intensity: grain.intensity,
            response: grain.response,
        },
        depth_of_field: engine_render::DepthOfField {
            enabled: dof.enabled,
            focus_distance: dof.focus_distance,
            aperture: dof.aperture,
            focal_length_mm: dof.focal_length_mm,
            max_blur_px: dof.max_blur_px,
        },
        ssr: engine_scene_render::ssr(post.ssr),
        motion_blur: engine_render::MotionBlur {
            enabled: motion.enabled,
            shutter_angle_deg: motion.shutter_angle_deg,
            samples: motion.samples,
            max_blur_px: motion.max_blur_px,
        },
    }
}

#[cfg(test)]
mod terrain_frame_tests {
    use super::map_terrain_frames;
    use engine_scene::WorldPoint;
    use std::collections::HashMap;

    #[derive(Debug, PartialEq)]
    struct TestFrame {
        resource: usize,
        origin: WorldPoint,
        casts_shadow: bool,
        layer: u8,
    }

    #[test]
    fn active_instances_share_the_path_resource_and_keep_their_origins() {
        let resources = HashMap::from([("terrain/shared.rveterrain", 7_usize)]);
        let frames = map_terrain_frames(
            [
                (
                    "terrain/shared.rveterrain",
                    WorldPoint::from_meters([1.0, 0.0, 2.0]),
                    true,
                    0,
                ),
                (
                    "terrain/shared.rveterrain",
                    WorldPoint::from_meters([-3.0, 4.0, 5.0]),
                    false,
                    31,
                ),
            ],
            |path| resources.get(path).copied(),
            |resource, origin, casts_shadow, layer| TestFrame {
                resource,
                origin,
                casts_shadow,
                layer,
            },
        );

        assert_eq!(
            frames,
            [
                TestFrame {
                    resource: 7,
                    origin: WorldPoint::from_meters([1.0, 0.0, 2.0]),
                    casts_shadow: true,
                    layer: 0,
                },
                TestFrame {
                    resource: 7,
                    origin: WorldPoint::from_meters([-3.0, 4.0, 5.0]),
                    casts_shadow: false,
                    layer: 31,
                },
            ]
        );
    }

    #[test]
    fn instances_without_a_gpu_resource_are_not_submitted() {
        let frames = map_terrain_frames(
            [(
                "terrain/empty.rveterrain",
                WorldPoint::from_meters([0.0; 3]),
                true,
                4,
            )],
            |_| None::<usize>,
            |resource, origin, casts_shadow, layer| TestFrame {
                resource,
                origin,
                casts_shadow,
                layer,
            },
        );
        assert!(frames.is_empty());
    }
}
