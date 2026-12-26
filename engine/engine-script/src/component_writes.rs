//! Заявки скриптов на изменение компонентов сцены во время игры: свет, видимость и материал
//! меш-рендерера, эмиттеры частиц, окружение, объёмный туман, LOD, звуковой источник, сплайн,
//! лента сплайна и след.
//!
//! Заявки накапливаются в транзакции вызова, проверяются при вызове и применяются `World` при
//! коммите. Команды эмиттеров частиц (перезапуск, выброс) уходят в очередь хоста: их
//! применяет рендер-поток.

use engine_files::VirtualPath;
use engine_scene::world::{MeshMaterialParams, ParticleCommand};
use engine_scene::{
    AudioSourceComponent, DirectionalLightComponent, FogQuality, ObjectHandle, PointLightComponent,
    ProceduralSkyComponent, SplineComponent, SplineMeshComponent, SpotLightComponent, TrailCommand,
    TrailRendererComponent, VolumetricFogComponent,
};
use std::collections::HashMap;

/// Наибольшее число команд эмиттеров, которые один вызов может поставить в очередь.
pub(crate) const MAX_PARTICLE_COMMANDS_PER_CALL: usize = 64;
/// Наибольшее число команд следам за один вызов скрипта.
pub(crate) const MAX_TRAIL_COMMANDS_PER_CALL: usize = 256;

#[derive(Default)]
pub(crate) struct ComponentWrites {
    pub(crate) directional_lights: HashMap<ObjectHandle, DirectionalLightComponent>,
    pub(crate) point_lights: HashMap<ObjectHandle, PointLightComponent>,
    pub(crate) spot_lights: HashMap<ObjectHandle, SpotLightComponent>,
    pub(crate) light_enabled: HashMap<ObjectHandle, bool>,
    pub(crate) mesh_visible: HashMap<ObjectHandle, bool>,
    /// Несколько вызовов за один кадр объединяются: заданные поля перекрывают прежние.
    pub(crate) mesh_material: HashMap<ObjectHandle, MeshMaterialParams>,
    /// Материал всех частей меш-рендерера по пути `.rvemat`; последний вызов за кадр побеждает.
    pub(crate) mesh_material_path: HashMap<ObjectHandle, VirtualPath>,
    pub(crate) particles_playing: HashMap<ObjectHandle, bool>,
    pub(crate) environment_intensity: HashMap<ObjectHandle, f32>,
    pub(crate) sky: HashMap<ObjectHandle, ProceduralSkyComponent>,
    pub(crate) fog: HashMap<ObjectHandle, VolumetricFogComponent>,
    /// Общее качество тумана: состояние хоста, а не мира.
    pub(crate) fog_quality: Option<FogQuality>,
    pub(crate) lod: HashMap<ObjectHandle, (Vec<f32>, Option<f32>)>,
    pub(crate) audio_sources: HashMap<ObjectHandle, AudioSourceComponent>,
    /// Сплайн целиком; `None` удаляет компонент.
    pub(crate) splines: HashMap<ObjectHandle, Option<SplineComponent>>,
    pub(crate) particle_commands: Vec<ParticleCommand>,
    pub(crate) spline_meshes: HashMap<ObjectHandle, SplineMeshComponent>,
    pub(crate) trails: HashMap<ObjectHandle, TrailRendererComponent>,
    /// Команды следам в порядке вызова; применяются после настроек.
    pub(crate) trail_commands: Vec<(ObjectHandle, TrailCommand)>,
}

impl ComponentWrites {
    pub(crate) fn clear(&mut self) {
        self.directional_lights.clear();
        self.point_lights.clear();
        self.spot_lights.clear();
        self.light_enabled.clear();
        self.mesh_visible.clear();
        self.mesh_material.clear();
        self.mesh_material_path.clear();
        self.particles_playing.clear();
        self.environment_intensity.clear();
        self.sky.clear();
        self.fog.clear();
        self.fog_quality = None;
        self.lod.clear();
        self.audio_sources.clear();
        self.splines.clear();
        self.particle_commands.clear();
        self.spline_meshes.clear();
        self.trails.clear();
        self.trail_commands.clear();
    }
}
