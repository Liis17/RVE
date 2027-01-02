//! Перевод компонентов сцены `engine-scene` в описания ресурсов `engine-render`.
//!
//! Крейт связывает формат сцены и renderer, чтобы runtime игры и редактор создавали ресурсы
//! по одному сопоставлению; сами `engine-scene` и `engine-render` друг от друга не зависят.
//! Загрузка файлов и создание GPU-ресурсов остаются у вызывающей стороны.

use engine_render::{
    FogQuality as RenderFogQuality, FogVolume, ParticleBlend, ParticleBurst, ParticleCollision,
    ParticleColorKey, ParticleEmitterDesc, ParticleFlipbook,
    ParticleRenderMode as RenderParticleMode, ParticleShape, ParticleSizeKey, ProjectorSource,
    SpotProjector, TextureId,
};
use engine_scene::{
    FogQuality, FogQualityMode, FogVolumeInstance, LocalLightState, ObjectHandle,
    ParticleBlendMode, ParticleEmitterComponent, ParticleRenderMode, ParticleShapeComponent,
    ProjectorShape, ProjectorSourceKind, ProjectorState, SceneFrame, ViewOrigin, WorldPoint,
};
use std::collections::HashMap;

pub mod billboard;
pub mod character;
#[cfg(feature = "compression")]
pub mod compression;
pub mod foliage;
pub mod leaves;
mod model;
mod particle_commands;
pub mod projector_video;
pub mod ribbon;
mod terrain;
pub mod terrain_stream;

pub use model::{
    create_model_mesh, create_scene_part, model_alpha_mode, model_tree_surface,
    model_tree_vertices, model_vertices,
};
pub use particle_commands::{ParticleCommandQueue, PlacedParticleCommand};
pub use terrain::{
    TerrainChunkBuffers, TerrainImage, TerrainLayerImages, TerrainLayerMap, TerrainLayerMaps,
    prepare_full_terrain_page, prepare_snapshot_terrain_page, prepare_terrain_page,
    terrain_chunk_data, terrain_chunk_data_from, terrain_far_chunk_data, terrain_hierarchy,
    terrain_hierarchy_config, terrain_layer_maps, terrain_material_means, terrain_normal,
    terrain_publish_group, terrain_publish_regions, terrain_render_desc,
};

/// Версия крейта, заданная в `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Матрица объекта вместе с точной позицией: запись истории движения, которую можно прочитать в
/// координатах любого следующего вида.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlacedModel {
    pub position: WorldPoint,
    pub model: [[f32; 4]; 4],
}

impl PlacedModel {
    /// Матрица в координатах вида `origin`. Неподвижный объект получает ту же матрицу до бита,
    /// даже если камера сменила сектор.
    pub fn in_view(&self, origin: ViewOrigin) -> Option<[[f32; 4]; 4]> {
        let mut model = self.model;
        model[3][..3].copy_from_slice(&self.position.in_view(origin)?);
        Some(model)
    }
}

/// Lit albedo and the optional sRGB texture shared by all instances of a decal material.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DecalMaterial {
    pub base_color: [f32; 3],
    pub texture: Option<TextureId>,
    pub texture_scale: f32,
}

/// Preserve the scene's projector order. Each view culls the full list independently.
pub fn decal(
    instance: &engine_scene::DecalInstance,
    material: DecalMaterial,
) -> engine_render::Decal {
    engine_render::Decal {
        model: instance.model.to_cols_array_2d(),
        position: instance.position,
        size: instance.decal.size,
        base_color: material.base_color,
        texture: material.texture,
        texture_scale: material.texture_scale,
        layer_mask: instance.decal.layer_mask,
        is_static: instance.is_static,
    }
}

/// Картинки проекторов по объектам; без записи картинка ещё не загружена или сломана.
pub type ProjectorImages = HashMap<ObjectHandle, TextureId>;

/// Убирает из кадра источники проекторов, картинка которых не готова: вместо неё светил бы белый
/// луч. Видео без кадра гасит сам рендер. Позиции источников остаются согласованы с ними по индексам. Возвращает объекты убранных.
pub fn drop_dark_projectors(frame: &mut SceneFrame, images: &ProjectorImages) -> Vec<ObjectHandle> {
    let dark_object = |light: &LocalLightState| match light {
        LocalLightState::Spot {
            projector: Some(projector),
            ..
        } if projector.source == ProjectorSourceKind::Image
            && !images.contains_key(&projector.object) =>
        {
            Some(projector.object)
        }
        _ => None,
    };
    let mut dark = Vec::new();
    if !frame
        .local_lights
        .iter()
        .any(|light| dark_object(light).is_some())
    {
        return dark;
    }
    let positions = std::mem::take(&mut frame.local_light_positions);
    let lights = std::mem::take(&mut frame.local_lights);
    for (light, position) in lights.into_iter().zip(positions) {
        if let Some(object) = dark_object(&light) {
            dark.push(object);
            continue;
        }
        frame.local_lights.push(light);
        frame.local_light_positions.push(position);
    }
    dark
}

/// Проектор источника кадра, из которого [`drop_dark_projectors`] убрал неготовые картинки.
pub fn spot_projector(state: ProjectorState, images: &ProjectorImages) -> SpotProjector {
    SpotProjector {
        source: match state.source {
            ProjectorSourceKind::None => None,
            ProjectorSourceKind::Image => images
                .get(&state.object)
                .copied()
                .map(ProjectorSource::Texture),
            ProjectorSourceKind::Video => Some(ProjectorSource::Video(projector_video::video_key(
                state.object,
            ))),
        },
        shape: match state.shape {
            ProjectorShape::Cone => engine_render::ProjectorShape::Cone,
            ProjectorShape::Rect => engine_render::ProjectorShape::Rect,
        },
        right: state.right,
    }
}

pub fn reflection_probe(
    probe: &engine_scene::ReflectionProbeInstance,
) -> engine_render::ReflectionProbe {
    engine_render::ReflectionProbe {
        scene: probe.scene,
        key: probe.object.to_abi().expect("live scene object"),
        center: probe.position,
        axes: probe.axes.to_cols_array_2d(),
        half_extents: probe.half_extents.to_array(),
        sphere: probe.sphere,
        blend_distance: probe.blend_distance,
    }
}

pub fn ssr(settings: engine_scene::SsrSettings) -> engine_render::Ssr {
    engine_render::Ssr {
        enabled: settings.enabled,
        max_distance: settings.max_distance,
        thickness: settings.thickness,
        max_steps: settings.max_steps,
        roughness_cutoff: settings.roughness_cutoff,
    }
}

/// Переводит объёмный туман сцены в объём renderer. `None` — туман выключен общей настройкой.
///
/// Собственное качество объёма важнее общего уровня, но не включает туман при `FogQuality::Off`.
pub fn fog_volume(instance: &FogVolumeInstance, global: FogQuality) -> Option<FogVolume> {
    let global = match global {
        FogQuality::Off => return None,
        FogQuality::Low => RenderFogQuality::Low,
        FogQuality::Medium => RenderFogQuality::Medium,
        FogQuality::High => RenderFogQuality::High,
    };
    let fog = &instance.fog;
    Some(FogVolume {
        transform: instance.model.to_cols_array_2d(),
        size: fog.size,
        edge_softness: fog.edge_softness,
        height_falloff: fog.height_falloff,
        color: fog.color,
        density: fog.density,
        opacity: fog.opacity,
        noise_scale: fog.noise_scale,
        noise_strength: fog.noise_strength,
        wind: fog.wind,
        turbulence: fog.turbulence,
        scattering: fog.scattering,
        anisotropy: fog.anisotropy,
        receive_shadows: fog.receive_shadows,
        quality: match fog.quality {
            FogQualityMode::Global => global,
            FogQualityMode::Low => RenderFogQuality::Low,
            FogQualityMode::Medium => RenderFogQuality::Medium,
            FogQualityMode::High => RenderFogQuality::High,
        },
    })
}

/// Переводит эмиттер сцены в описание эмиттера renderer.
///
/// `texture` — уже созданная вызывающим текстура `component.texture`, `None` — процедурный диск.
/// Диапазоны не проверяются: компонент проверяет engine-scene, описание — `create_particle_emitter`.
pub fn particle_emitter_desc(
    component: &ParticleEmitterComponent,
    texture: Option<TextureId>,
) -> ParticleEmitterDesc {
    ParticleEmitterDesc {
        render_mode: match component.render_mode {
            ParticleRenderMode::Billboard => RenderParticleMode::Billboard,
            ParticleRenderMode::Mesh => RenderParticleMode::Mesh,
        },
        casts_shadow: component.casts_shadow,
        capacity: component.capacity,
        blend: match component.blend {
            ParticleBlendMode::Additive => ParticleBlend::Additive,
            ParticleBlendMode::Alpha => ParticleBlend::Alpha,
        },
        shape: match component.shape {
            ParticleShapeComponent::Point {} => ParticleShape::Point,
            ParticleShapeComponent::Sphere { radius } => ParticleShape::Sphere { radius },
            ParticleShapeComponent::Cone { angle, radius } => ParticleShape::Cone { angle, radius },
            ParticleShapeComponent::Box { half_extents } => ParticleShape::Box { half_extents },
            ParticleShapeComponent::Segment { length, angle } => {
                ParticleShape::Segment { length, angle }
            }
        },
        rate: component.rate,
        bursts: component
            .bursts
            .iter()
            .map(|burst| ParticleBurst {
                time: burst.time,
                count: burst.count,
            })
            .collect(),
        duration: component.duration,
        looping: component.looping,
        lifetime: component.lifetime,
        speed: component.speed,
        size: component.size,
        rotation: component.rotation,
        angular_velocity: component.angular_velocity,
        gravity: component.gravity,
        drag: component.drag,
        wind_influence: component.wind_influence,
        color_over_life: component
            .color_over_life
            .iter()
            .map(|key| ParticleColorKey {
                time: key.time,
                color: key.color,
            })
            .collect(),
        size_over_life: component
            .size_over_life
            .iter()
            .map(|key| ParticleSizeKey {
                time: key.time,
                size: key.size,
            })
            .collect(),
        texture,
        flipbook: ParticleFlipbook {
            columns: component.flipbook.columns,
            rows: component.flipbook.rows,
            frames_per_second: component.flipbook.frames_per_second,
        },
        soft_distance: component.soft_distance,
        collision: component.collision.map(|collision| ParticleCollision {
            restitution: collision.restitution,
            friction: collision.friction,
            thickness: collision.thickness,
        }),
        seed: component.seed,
    }
}

/// Copies the runtime scene wind into the renderer frame contract.
pub fn scene_wind(wind: engine_scene::SceneWind) -> engine_render::terrain_foliage::Wind {
    engine_render::terrain_foliage::Wind {
        direction: wind.direction,
        strength: wind.strength,
        gust_strength: wind.gust_strength,
        gust_frequency: wind.gust_frequency,
    }
}

#[cfg(test)]
mod tests {
    use super::{RenderFogQuality, fog_volume, particle_emitter_desc};
    use engine_render::{
        FogVolume, MAX_ADDITIVE_PARTICLE_CAPACITY as RENDER_ADDITIVE,
        MAX_ALPHA_PARTICLE_CAPACITY as RENDER_ALPHA, MAX_MESH_PARTICLE_CAPACITY as RENDER_MESH,
        ParticleBlend, ParticleBurst, ParticleCollision, ParticleColorKey, ParticleEmitterDesc,
        ParticleFlipbook, ParticleRenderMode as RenderParticleMode, ParticleShape, ParticleSizeKey,
    };
    use engine_scene::{
        FogQuality, FogVolumeInstance, MAX_ADDITIVE_PARTICLE_CAPACITY as SCENE_ADDITIVE,
        MAX_ALPHA_PARTICLE_CAPACITY as SCENE_ALPHA, MAX_MESH_PARTICLE_CAPACITY as SCENE_MESH,
        ParticleBlendMode, ParticleBurstComponent, ParticleCollisionComponent,
        ParticleColorKeyComponent, ParticleEmitterComponent, ParticleFlipbookComponent,
        ParticleRenderMode, ParticleShapeComponent, ParticleSizeKeyComponent,
    };

    #[test]
    fn capacity_limits_match_between_scene_and_render() {
        assert_eq!(SCENE_ADDITIVE, RENDER_ADDITIVE);
        assert_eq!(SCENE_ALPHA, RENDER_ALPHA);
        assert_eq!(SCENE_MESH, RENDER_MESH);
    }

    #[test]
    fn component_maps_every_field_into_render_description() {
        let component = ParticleEmitterComponent {
            render_mode: ParticleRenderMode::Mesh,
            casts_shadow: false,
            capacity: 1024,
            blend: ParticleBlendMode::Alpha,
            shape: ParticleShapeComponent::Cone {
                angle: 0.3,
                radius: 0.5,
            },
            rate: 45.0,
            bursts: vec![
                ParticleBurstComponent {
                    time: 0.2,
                    count: 9,
                },
                ParticleBurstComponent {
                    time: 1.5,
                    count: 3,
                },
            ],
            duration: 2.0,
            looping: false,
            lifetime: [1.0, 3.0],
            speed: [0.5, 1.5],
            size: [0.2, 0.4],
            rotation: [0.0, 1.0],
            angular_velocity: [-1.0, 1.0],
            gravity: [0.0, -9.8, 0.0],
            drag: 0.25,
            wind_influence: 1.5,
            color_over_life: vec![
                ParticleColorKeyComponent {
                    time: 0.0,
                    color: [1.0, 0.5, 0.0, 1.0],
                },
                ParticleColorKeyComponent {
                    time: 1.0,
                    color: [2.0, 2.0, 2.0, 0.0],
                },
            ],
            size_over_life: vec![ParticleSizeKeyComponent {
                time: 0.5,
                size: 2.0,
            }],
            texture: None,
            flipbook: ParticleFlipbookComponent {
                columns: 4,
                rows: 2,
                frames_per_second: 6.0,
            },
            soft_distance: 0.75,
            collision: Some(ParticleCollisionComponent {
                restitution: 0.3,
                friction: 0.1,
                thickness: 0.05,
            }),
            seed: 42,
        };
        let expected = ParticleEmitterDesc {
            render_mode: RenderParticleMode::Mesh,
            casts_shadow: false,
            capacity: 1024,
            blend: ParticleBlend::Alpha,
            shape: ParticleShape::Cone {
                angle: 0.3,
                radius: 0.5,
            },
            rate: 45.0,
            bursts: vec![
                ParticleBurst {
                    time: 0.2,
                    count: 9,
                },
                ParticleBurst {
                    time: 1.5,
                    count: 3,
                },
            ],
            duration: 2.0,
            looping: false,
            lifetime: [1.0, 3.0],
            speed: [0.5, 1.5],
            size: [0.2, 0.4],
            rotation: [0.0, 1.0],
            angular_velocity: [-1.0, 1.0],
            gravity: [0.0, -9.8, 0.0],
            drag: 0.25,
            wind_influence: 1.5,
            color_over_life: vec![
                ParticleColorKey {
                    time: 0.0,
                    color: [1.0, 0.5, 0.0, 1.0],
                },
                ParticleColorKey {
                    time: 1.0,
                    color: [2.0, 2.0, 2.0, 0.0],
                },
            ],
            size_over_life: vec![ParticleSizeKey {
                time: 0.5,
                size: 2.0,
            }],
            texture: None,
            flipbook: ParticleFlipbook {
                columns: 4,
                rows: 2,
                frames_per_second: 6.0,
            },
            soft_distance: 0.75,
            collision: Some(ParticleCollision {
                restitution: 0.3,
                friction: 0.1,
                thickness: 0.05,
            }),
            seed: 42,
        };
        assert_eq!(particle_emitter_desc(&component, None), expected);
    }

    #[test]
    fn every_shape_maps_to_the_matching_render_shape() {
        let cases = [
            (ParticleShapeComponent::Point {}, ParticleShape::Point),
            (
                ParticleShapeComponent::Sphere { radius: 2.0 },
                ParticleShape::Sphere { radius: 2.0 },
            ),
            (
                ParticleShapeComponent::Cone {
                    angle: 0.1,
                    radius: 0.0,
                },
                ParticleShape::Cone {
                    angle: 0.1,
                    radius: 0.0,
                },
            ),
            (
                ParticleShapeComponent::Box {
                    half_extents: [1.0, 2.0, 3.0],
                },
                ParticleShape::Box {
                    half_extents: [1.0, 2.0, 3.0],
                },
            ),
            (
                ParticleShapeComponent::Segment {
                    length: 4.0,
                    angle: 0.2,
                },
                ParticleShape::Segment {
                    length: 4.0,
                    angle: 0.2,
                },
            ),
        ];
        for (shape, expected) in cases {
            let component = ParticleEmitterComponent {
                shape,
                ..ParticleEmitterComponent::default()
            };
            assert_eq!(particle_emitter_desc(&component, None).shape, expected);
        }
    }

    fn fog_instance(fields: &str) -> FogVolumeInstance {
        let source = format!(
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"fog\"\n[objects.volumetric_fog]\n{fields}"
        );
        let document = engine_scene::SceneDocument::parse("fog.rvescene", &source).unwrap();
        let mut world = engine_scene::World::from_document(&document).unwrap();
        world.build_frame().0.fog_volumes[0]
    }

    #[test]
    fn default_fog_maps_to_render_default() {
        assert_eq!(
            fog_volume(&fog_instance(""), FogQuality::Medium),
            Some(FogVolume::default())
        );
    }

    #[test]
    fn fog_component_maps_every_field() {
        let mut instance = fog_instance(
            "size = [1.0, 2.0, 3.0]\nedge_softness = 0.4\nheight_falloff = 0.5\ncolor = [0.1, 0.2, 0.3]\ndensity = 0.6\nopacity = 0.7\nnoise_scale = 8.0\nnoise_strength = 0.9\nwind = [1.1, 1.2, 1.3]\nturbulence = 1.4\nscattering = 1.5\nanisotropy = -0.6\nreceive_shadows = false\nquality = \"high\"\n",
        );
        instance.model.w_axis.x = 5.0;
        let volume = fog_volume(&instance, FogQuality::Low).unwrap();
        assert_eq!(
            volume,
            FogVolume {
                transform: instance.model.to_cols_array_2d(),
                size: [1.0, 2.0, 3.0],
                edge_softness: 0.4,
                height_falloff: 0.5,
                color: [0.1, 0.2, 0.3],
                density: 0.6,
                opacity: 0.7,
                noise_scale: 8.0,
                noise_strength: 0.9,
                wind: [1.1, 1.2, 1.3],
                turbulence: 1.4,
                scattering: 1.5,
                anisotropy: -0.6,
                receive_shadows: false,
                quality: RenderFogQuality::High,
            }
        );
    }

    #[test]
    fn global_fog_quality_applies_only_to_volumes_that_use_it_and_off_hides_all() {
        let global = fog_instance("");
        let own = fog_instance("quality = \"high\"\n");
        let quality = |instance, setting| fog_volume(instance, setting).map(|fog| fog.quality);
        for (setting, expected) in [
            (FogQuality::Low, RenderFogQuality::Low),
            (FogQuality::Medium, RenderFogQuality::Medium),
            (FogQuality::High, RenderFogQuality::High),
        ] {
            assert_eq!(quality(&global, setting), Some(expected));
            assert_eq!(quality(&own, setting), Some(RenderFogQuality::High));
        }
        assert_eq!(quality(&global, FogQuality::Off), None);
        assert_eq!(quality(&own, FogQuality::Off), None);
    }

    #[test]
    fn scene_defaults_map_to_render_defaults() {
        // Пустой `[objects.particle_emitter]` должен давать то же, что описание renderer по умолчанию.
        assert_eq!(
            particle_emitter_desc(&ParticleEmitterComponent::default(), None),
            ParticleEmitterDesc::default()
        );
    }
}
