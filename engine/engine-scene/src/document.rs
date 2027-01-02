//! TOML-документы сцен и их проверенная схема, независимая от renderer.

use crate::CameraSettings;
use crate::acoustics::{
    AcousticProbesComponent, AcousticShapeComponent, validate_acoustic_probes,
    validate_acoustic_shape,
};
use crate::animation::{AnimatorComponent, validate_animator};
use crate::asset_kind::AssetKind;
use crate::audio::{AudioSourceComponent, validate_audio_source};
use crate::audio_zone::{AudioZoneComponent, validate_audio_zone};
use crate::character::{
    HearingComponent, NpcControllerComponent, PlayerControllerComponent, VisionComponent,
};
use crate::decal::{DecalComponent, validate_decal};
use crate::fog::{VolumetricFogComponent, validate_volumetric_fog};
use crate::joint::{JointBody, JointComponent, joint_bodies_problem, joint_problem};
use crate::material_slots_serde;
use crate::network::{
    NetworkIdentityComponent, NetworkTransformComponent, validate_network_object,
    validate_scene_net_ids,
};
use crate::particles::{
    ParticleEmitterComponent, validate_particle_emitter, validate_particle_mesh,
};
use crate::physics_material::PhysicsMaterialSettings;
use crate::position::{PositionParts, ScenePosition, position_from_fields, position_to_fields};
use crate::prefab::{PREFAB_EXTENSION, PrefabInstance};
use crate::projector::{ProjectorComponent, validate_projector, validate_projector_light};
use crate::reflection_probe::{ReflectionProbeComponent, validate_reflection_probe};
use crate::ribbon::{SplineMeshComponent, TrailRendererComponent, validate_object_ribbons};
use crate::spline::{SplineComponent, spline_problem};
use crate::terrain::TerrainComponent;
use crate::ui_canvas::{UiCanvasComponent, validate_ui_canvas};
use crate::world::{LocalTransform, calculate_world_matrices};
use engine_files::VirtualPath;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde::ser::{SerializeMap, SerializeSeq};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::error::Error;
use std::fmt;
use std::path::Path;

/// Ошибка разбора или проверки сцены с меткой источника и необязательным id объекта.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SceneError {
    pub source: String,
    pub object_id: Option<String>,
    pub message: String,
}

impl SceneError {
    pub(crate) fn new(source: &str, object_id: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            source: source.to_owned(),
            object_id: object_id.map(str::to_owned),
            message: message.into(),
        }
    }
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.object_id {
            Some(id) => write!(f, "{}: объект {id:?}: {}", self.source, self.message),
            None => write!(f, "{}: {}", self.source, self.message),
        }
    }
}

impl Error for SceneError {}

/// Разобранный и проверенный документ `.rvescene`.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneDocument {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wind: Option<crate::SceneWind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub navigation: Option<crate::SceneNavigation>,
    #[serde(default)]
    pub assets: Vec<SceneAsset>,
    #[serde(default)]
    pub objects: Vec<SceneObject>,
    /// Экземпляры префабов; см. [`crate::prefab`]. Пустой список не сериализуется,
    /// поэтому сцены без префабов сохраняются как прежде.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instances: Vec<PrefabInstance>,
    #[serde(skip)]
    pub(crate) source_label: String,
    #[serde(skip)]
    pub(crate) kind: DocumentKind,
    /// Результат [`crate::prefab::expand`]: id объектов могут содержать точки.
    #[serde(skip)]
    pub(crate) expanded: bool,
    /// Id объекта раскрытого документа → id корня его ближайшего объемлющего экземпляра.
    #[serde(skip)]
    pub(crate) instance_roots: std::collections::BTreeMap<String, String>,
}

/// Вид документа: сцена или префаб `.rveprefab`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum DocumentKind {
    #[default]
    Scene,
    Prefab,
}

impl SceneDocument {
    /// Разбирает TOML и проверяет идентификаторы, ссылки, числа и мировые базисы.
    pub fn parse(source_label: impl Into<String>, input: &str) -> Result<Self, SceneError> {
        Self::parse_kind(source_label.into(), input, DocumentKind::Scene)
    }

    /// Разбирает префаб `.rveprefab`: схема та же, что у сцены, но ровно один корень
    /// (объект или экземпляр) и камера не обязательна.
    pub fn parse_prefab(source_label: impl Into<String>, input: &str) -> Result<Self, SceneError> {
        Self::parse_kind(source_label.into(), input, DocumentKind::Prefab)
    }

    fn parse_kind(
        source_label: String,
        input: &str,
        kind: DocumentKind,
    ) -> Result<Self, SceneError> {
        let value: toml::Value = toml::from_str(input)
            .map_err(|error| SceneError::new(&source_label, None, error.to_string()))?;
        validate_raw_virtual_paths(&value, &source_label)?;
        let mut document: Self = toml::from_str(input)
            .map_err(|error| SceneError::new(&source_label, None, error.to_string()))?;
        document.source_label = source_label;
        document.kind = kind;
        if let Some(wind) = document.wind {
            document.wind = Some(wind.validated(&document.source_label)?);
        }
        document.validate()?;
        Ok(document)
    }

    /// Сериализует документ в форматированный TOML.
    pub fn to_toml(&self) -> Result<String, SceneError> {
        if self.expanded {
            return Err(SceneError::new(
                &self.source_label,
                None,
                "раскрытый документ префабов не сохраняется; сохраняйте авторский документ",
            ));
        }
        toml::to_string_pretty(self)
            .map_err(|error| SceneError::new(&self.source_label, None, error.to_string()))
    }

    /// Документ разобран как префаб `.rveprefab`.
    pub fn is_prefab(&self) -> bool {
        self.kind == DocumentKind::Prefab
    }

    /// Документ получен из [`crate::prefab::expand`] и не содержит экземпляров.
    pub fn is_expanded(&self) -> bool {
        self.expanded
    }

    /// Тот же документ как префаб; editor создаёт так `.rveprefab` из поддерева сцены.
    pub fn into_prefab(mut self, source_label: impl Into<String>) -> Self {
        self.kind = DocumentKind::Prefab;
        self.source_label = source_label.into();
        self
    }

    /// Предупреждение о позициях, которые подсистемы `f32` передают с потерей: объект с
    /// `position_parts` или мировая позиция, расходящаяся с матрицей `f32` больше чем на
    /// [`crate::PRECISION_TOLERANCE_M`]. Документ с экземплярами сначала раскрывают через
    /// [`crate::prefab::expand`]. Не больше одного предупреждения с примером объекта.
    pub fn precision_warning(&self) -> Option<crate::SceneWarning> {
        crate::position::precision_warning(&self.source_label, &self.objects)
    }

    /// Метка источника, переданная в [`SceneDocument::parse`].
    pub fn source_label(&self) -> &str {
        &self.source_label
    }

    /// Проверяет идентификаторы, ссылки, числа и мировые базисы уже изменённого документа.
    ///
    /// Документ с `instances` проверяется только локально: формат, ресурсы и overrides.
    /// Существование родителей, циклы, камеры, свет и базисы зависят от содержимого
    /// префабов и проверяются на результате [`crate::prefab::expand`].
    pub fn validate(&self) -> Result<(), SceneError> {
        let source = &self.source_label;
        if let Some(wind) = self.wind {
            if self.kind == DocumentKind::Prefab {
                return Err(SceneError::new(
                    source,
                    None,
                    "wind is not allowed in a prefab",
                ));
            }
            wind.validated(source)?;
        }
        if let Some(navigation) = self.navigation {
            if self.kind == DocumentKind::Prefab {
                return Err(SceneError::new(
                    source,
                    None,
                    "navigation is not allowed in a prefab",
                ));
            }
            navigation.validate(source)?;
        }
        let mut asset_paths = HashSet::with_capacity(self.assets.len());
        for asset in &self.assets {
            if !asset_paths.insert(asset.path.clone()) {
                return Err(SceneError::new(
                    source,
                    None,
                    format!("повторяется путь ресурса /{}", asset.path.as_str()),
                ));
            }
            if let Some(archive) = &asset.archive
                && (!valid_ascii_name(archive, true)
                    || ["base", "shared"]
                        .iter()
                        .any(|reserved| archive.eq_ignore_ascii_case(reserved)))
            {
                return Err(SceneError::new(
                    source,
                    None,
                    format!("некорректное имя архива {archive:?}"),
                ));
            }
            if asset.auto_character && AssetKind::of(asset.path.as_str()) != AssetKind::Model {
                return Err(SceneError::new(
                    source,
                    None,
                    format!(
                        "ресурс /{}: auto_character = true допускается только для моделей и клипов персонажа",
                        asset.path.as_str()
                    ),
                ));
            }
            if let Some(max_instances) = asset.max_instances {
                let is_prefab = Path::new(asset.path.as_str())
                    .extension()
                    .and_then(|value| value.to_str())
                    .is_some_and(|value| value.eq_ignore_ascii_case(PREFAB_EXTENSION));
                if !is_prefab || max_instances == 0 {
                    return Err(SceneError::new(
                        source,
                        None,
                        format!(
                            "max_instances ресурса /{} допустим только для .{PREFAB_EXTENSION} и должен быть больше 0",
                            asset.path.as_str()
                        ),
                    ));
                }
            }
        }

        let mut object_indices = HashMap::with_capacity(self.objects.len());
        for (index, object) in self.objects.iter().enumerate() {
            if object.keep_on_load && object.parent.is_some() {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "keep_on_load is only valid on a root object",
                ));
            }
            if self.expanded {
                if !crate::prefab::valid_expanded_id(&object.id) {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "раскрытый id должен состоять из сегментов [A-Za-z0-9_-]{1,64} через точку и быть не длиннее 255 байт",
                    ));
                }
            } else if !valid_ascii_name(&object.id, true) {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "id должен соответствовать [A-Za-z0-9_-]{1,64}",
                ));
            }
            if !object.tag.is_empty() && !valid_ascii_name(&object.tag, true) {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "tag должен соответствовать [A-Za-z0-9_-]{1,64}",
                ));
            }
            if object.layer >= LAYER_COUNT {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    format!("layer должен быть в диапазоне 0..{LAYER_COUNT}"),
                ));
            }
            if object_indices.insert(object.id.as_str(), index).is_some() {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "id объекта уже используется",
                ));
            }
        }
        crate::prefab::validate_instances(self, &asset_paths, &object_indices)?;
        if self.kind == DocumentKind::Prefab {
            validate_prefab_object_refs(self, &object_indices)?;
        }
        let local_only = !self.instances.is_empty();
        if self.kind == DocumentKind::Prefab {
            let roots = self
                .objects
                .iter()
                .map(|object| &object.parent)
                .chain(self.instances.iter().map(|instance| &instance.parent))
                .filter(|parent| parent.is_none())
                .count();
            if roots != 1 {
                return Err(SceneError::new(
                    source,
                    None,
                    format!(
                        "префаб должен иметь ровно один корневой объект или экземпляр, найдено {roots}"
                    ),
                ));
            }
        }

        validate_joints(self, &object_indices, local_only)?;

        let mut camera_count = 0;
        let mut active_camera_count = 0;
        let mut light_count = 0;
        let mut environment_count = 0;
        for object in &self.objects {
            if let Some(parent) = &object.parent
                && !local_only
                && !object_indices.contains_key(parent.as_str())
            {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    format!("родитель {parent:?} не существует"),
                ));
            }
            if let Some(parent) = &object.parent
                && object.is_static
                && object_indices
                    .get(parent.as_str())
                    .is_some_and(|&index| !self.objects[index].is_static)
            {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    format!("родитель {parent:?} статического объекта должен быть статическим"),
                ));
            }
            validate_transform(source, object)?;
            if let Some(terrain) = &object.terrain {
                if self.kind == DocumentKind::Prefab {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "префаб не может содержать terrain",
                    ));
                }
                if object.parent.is_some() {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "terrain должен находиться на корневом объекте",
                    ));
                }
                if !object.is_static {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "terrain должен находиться на статическом объекте",
                    ));
                }
                if object.transform.rotation != [0.0; 3] || object.transform.scale != [1.0; 3] {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "terrain требует нулевой rotation и единичный scale",
                    ));
                }
                if object.keep_on_load {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "terrain не может иметь keep_on_load",
                    ));
                }
                if terrain
                    .stream_distance
                    .is_some_and(|distance| !distance.is_finite() || distance <= 0.0)
                {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "terrain.stream_distance должен быть конечным числом больше 0",
                    ));
                }
                require_asset_path(
                    source,
                    &object.id,
                    &asset_paths,
                    &terrain.terrain,
                    "terrain",
                )?;
                require_extension(
                    source,
                    &object.id,
                    &terrain.terrain,
                    "rveterrain",
                    "terrain",
                )?;
            }
            validate_static_object(source, object)?;
            validate_physics_components(source, object)?;
            crate::character::validate_character(self, object, &object_indices)?;
            validate_network_object(source, object)?;
            if let Some(camera) = &object.camera {
                if let Some(far) = camera.far
                    && (!far.is_finite()
                        || far <= 0.0
                        || (camera.settings.is_none()
                            && far <= CameraSettings::default().projection.near))
                {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "camera.far must be finite and greater than near",
                    ));
                }
                camera_count += 1;
                active_camera_count += usize::from(camera.active);
                if let Some(settings) = &camera.settings {
                    require_asset_path(
                        source,
                        &object.id,
                        &asset_paths,
                        settings,
                        "настройки камеры",
                    )?;
                    require_extension(
                        source,
                        &object.id,
                        settings,
                        "camerasettings",
                        "настройки камеры",
                    )?;
                }
                if let Some(post_process) = &camera.post_process {
                    require_asset_path(
                        source,
                        &object.id,
                        &asset_paths,
                        post_process,
                        "постобработка камеры",
                    )?;
                    require_extension(
                        source,
                        &object.id,
                        post_process,
                        "postprocess",
                        "постобработка камеры",
                    )?;
                }
                validate_screen_shaders(source, &object.id, &asset_paths, &camera.screen_shaders)?;
            }
            for material in object
                .collider
                .as_ref()
                .and_then(|c| c.material.as_ref())
                .into_iter()
                .chain(
                    object
                        .terrain
                        .as_ref()
                        .and_then(|terrain| terrain.physics_material.as_ref()),
                )
            {
                require_asset_path(
                    source,
                    &object.id,
                    &asset_paths,
                    material,
                    "физический материал",
                )?;
                require_extension(
                    source,
                    &object.id,
                    material,
                    "rvephysmat",
                    "физический материал",
                )?;
            }
            if let Some(light) = &object.directional_light {
                light_count += 1;
                validate_light(source, object, light)?;
            }
            if let Some(light) = &object.point_light {
                validate_point_light(source, object, light)?;
            }
            if let Some(light) = &object.spot_light {
                validate_spot_light(source, object, light)?;
            }
            if let Some(projector) = &object.projector {
                validate_projector(source, &object.id, &asset_paths, projector)?;
                validate_projector_light(source, object)?;
            }
            if let Some(environment) = &object.environment {
                environment_count += 1;
                validate_environment(source, &object.id, &asset_paths, environment)?;
            }
            if let Some(audio) = &object.audio_source {
                validate_audio_source(source, &object.id, &asset_paths, audio)?;
            }
            if let Some(zone) = &object.audio_zone {
                validate_audio_zone(source, &object.id, &asset_paths, zone)?;
            }
            if let Some(shape) = &object.acoustic_shape {
                validate_acoustic_shape(source, &object.id, &asset_paths, shape)?;
            }
            if let Some(probes) = &object.acoustic_probes {
                validate_acoustic_probes(source, &object.id, probes)?;
            }
            if let Some(animator) = &object.animator {
                validate_animator(source, object, &asset_paths, animator)?;
                // A prefab root gets its parent on expansion or spawn.
                if animator.inherit_pose
                    && !local_only
                    && (!self.is_prefab() || object.parent.is_some())
                {
                    let parent = object
                        .parent
                        .as_deref()
                        .and_then(|id| self.objects[object_indices[id]].animator.as_ref());
                    crate::animation::validate_pose_parent(
                        source,
                        &object.id,
                        Some(animator),
                        parent,
                    )?;
                }
            }
            if let Some(canvas) = &object.ui_canvas {
                validate_ui_canvas(source, &object.id, &asset_paths, canvas)?;
            }
            if let Some(emitter) = &object.particle_emitter {
                validate_particle_emitter(source, &object.id, &asset_paths, emitter)?;
                validate_particle_mesh(source, object)?;
            }
            if let Some(problem) = object.spline.as_ref().and_then(spline_problem) {
                return Err(SceneError::new(source, Some(&object.id), problem));
            }
            validate_object_ribbons(source, &asset_paths, object)?;
            if let Some(fog) = &object.volumetric_fog {
                validate_volumetric_fog(source, &object.id, fog)?;
            }
            if let Some(decal) = &object.decal {
                validate_decal(source, &object.id, &asset_paths, decal)?;
            }
            if let Some(probe) = &object.reflection_probe {
                validate_reflection_probe(source, &object.id, probe)?;
            }
            if let Some(mesh) = &object.mesh_renderer {
                require_asset_path(source, &object.id, &asset_paths, &mesh.model, "модель")?;
                require_model_extension(source, &object.id, &mesh.model, "модель")?;
                if let Some(texture) = &mesh.texture {
                    require_asset_path(source, &object.id, &asset_paths, texture, "текстура")?;
                    require_extension(source, &object.id, texture, "png", "текстура")?;
                }
                for material in mesh.materials.iter().flatten() {
                    require_asset_path(
                        source,
                        &object.id,
                        &asset_paths,
                        material,
                        "материал части меша",
                    )?;
                    require_extension(
                        source,
                        &object.id,
                        material,
                        "rvemat",
                        "материал части меша",
                    )?;
                }
                if let Some(material) = &mesh.material {
                    validate_material_override(source, &object.id, &asset_paths, material)?;
                }
            }
            if let Some(group) = &object.lod_group {
                if object.mesh_renderer.is_none() {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        "lod_group требует mesh_renderer",
                    ));
                }
                if group.levels.is_empty() || group.levels.len() > MAX_LOD_LEVELS {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        format!("lod_group должен содержать от 1 до {MAX_LOD_LEVELS} уровней"),
                    ));
                }
                if let Some(problem) = group.threshold_problem() {
                    return Err(SceneError::new(source, Some(&object.id), problem));
                }
                for level in &group.levels {
                    let model =
                        parse_lod_path(source, &object.id, &level.model, "lod_group.levels.model")?;
                    require_asset_path(source, &object.id, &asset_paths, &model, "модель LOD")?;
                    require_model_extension(source, &object.id, &model, "модель LOD")?;
                    if let Some(texture) = &level.texture {
                        let texture = parse_lod_path(
                            source,
                            &object.id,
                            texture,
                            "lod_group.levels.texture",
                        )?;
                        require_asset_path(
                            source,
                            &object.id,
                            &asset_paths,
                            &texture,
                            "текстура LOD",
                        )?;
                        require_extension(source, &object.id, &texture, "png", "текстура LOD")?;
                    }
                }
            }
            for script in &object.lite_scripts {
                require_asset_path(
                    source,
                    &object.id,
                    &asset_paths,
                    &script.path,
                    "lite-скрипт",
                )?;
                require_extension(source, &object.id, &script.path, "lua", "lite-скрипт")?;
                validate_params(source, object, &script.params)?;
            }
            for script in &object.heavy_scripts {
                if !valid_ascii_name(&script.name, false) {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        format!(
                            "имя heavy-скрипта {:?} должно соответствовать [A-Za-z0-9_]{{1,64}}",
                            script.name
                        ),
                    ));
                }
                validate_params(source, object, &script.params)?;
            }
        }

        if !local_only {
            validate_scene_net_ids(source, &self.objects)?;
        }
        if camera_count == 0 && self.kind == DocumentKind::Scene && !local_only {
            return Err(SceneError::new(
                source,
                None,
                "сцена должна содержать хотя бы одну камеру",
            ));
        }
        if active_camera_count > 1 {
            return Err(SceneError::new(
                source,
                None,
                "в сцене допускается не более одной активной камеры",
            ));
        }
        // До раскрытия активная камера может находиться внутри экземпляра.
        if camera_count > 1 && active_camera_count == 0 && !local_only {
            return Err(SceneError::new(
                source,
                None,
                "при нескольких камерах одна должна иметь active = true",
            ));
        }
        if light_count > 1 {
            return Err(SceneError::new(
                source,
                None,
                format!(
                    "в сцене допускается не более одного directional_light, найдено {light_count}"
                ),
            ));
        }
        if environment_count > 1 {
            return Err(SceneError::new(
                source,
                None,
                format!(
                    "в сцене допускается не более одного environment, найдено {environment_count}"
                ),
            ));
        }
        if local_only {
            return Ok(());
        }

        let world_matrices = validated_world_matrices(self, &object_indices)?;
        for (index, object) in self.objects.iter().enumerate() {
            let matrix = world_matrices[index];
            if !matrix.is_finite() {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "мировая матрица содержит не конечные значения",
                ));
            }
            if object.camera.is_some()
                && camera_from_matrix(matrix, CameraSettings::default()).is_none()
            {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "мировые базисы камеры должны быть конечными, ненулевыми и неколлинеарными",
                ));
            }
            if object.directional_light.is_some() && light_direction_from_matrix(matrix).is_none() {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "мировое направление directional_light должно быть конечным и ненулевым",
                ));
            }
            if object.spot_light.is_some() && light_direction_from_matrix(matrix).is_none() {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "мировое направление spot_light должно быть конечным и ненулевым",
                ));
            }
        }
        Ok(())
    }
}

fn validate_prefab_object_refs(
    document: &SceneDocument,
    object_indices: &HashMap<&str, usize>,
) -> Result<(), SceneError> {
    let instance_ids = document
        .instances
        .iter()
        .map(|instance| instance.id.as_str())
        .collect::<HashSet<_>>();
    let valid_ref = |reference: &str| {
        object_indices.contains_key(reference)
            || reference.split_once('.').is_some_and(|(instance, local)| {
                !local.is_empty() && instance_ids.contains(instance)
            })
    };
    let validate_params = |owner: &str, params: &BTreeMap<String, ParamValue>| {
        fn refs<'a>(value: &'a ParamValue, output: &mut Vec<&'a str>) {
            match value {
                ParamValue::Object(id) if !id.is_empty() => output.push(id),
                ParamValue::Array(values) => {
                    for value in values {
                        refs(value, output);
                    }
                }
                _ => {}
            }
        }
        let mut references = Vec::new();
        for value in params.values() {
            refs(value, &mut references);
        }
        if let Some(reference) = references
            .into_iter()
            .find(|reference| !valid_ref(reference))
        {
            Err(SceneError::new(
                document.source_label(),
                Some(owner),
                format!("ссылка на объект {reference:?} выходит за пределы префаба"),
            ))
        } else {
            Ok(())
        }
    };
    // Корень вложенного экземпляра — его собственный id.
    let validate_joint = |owner: &str, joint: Option<&JointComponent>| {
        let outside = joint
            .and_then(|joint| joint.connected.as_deref())
            .filter(|connected| !valid_ref(connected) && !instance_ids.contains(connected));
        match outside {
            Some(connected) => Err(SceneError::new(
                document.source_label(),
                Some(owner),
                format!("joint.connected {connected:?} выходит за пределы префаба"),
            )),
            None => Ok(()),
        }
    };
    for object in &document.objects {
        validate_joint(&object.id, object.joint.as_ref())?;
        for script in &object.lite_scripts {
            validate_params(&object.id, &script.params)?;
        }
        for script in &object.heavy_scripts {
            validate_params(&object.id, &script.params)?;
        }
    }
    for instance in &document.instances {
        for change in &instance.overrides {
            validate_joint(&instance.id, change.joint.as_ref())?;
            for params in &change.lite_params {
                validate_params(&instance.id, &params.params)?;
            }
            for params in &change.heavy_params {
                validate_params(&instance.id, &params.params)?;
            }
        }
    }
    Ok(())
}

/// Ресурс, объявленный для включения в архив сцены.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneAsset {
    #[serde(with = "virtual_path_serde")]
    pub path: VirtualPath,
    #[serde(default)]
    pub archive: Option<String>,
    /// Лимит живых spawn-экземпляров; допустим только для `.rveprefab` и больше нуля.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_instances: Option<u32>,
    /// Автоматическая регистрация модели или клипа персонажа редактором.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_character: bool,
}

/// Объект сцены в порядке документа.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneObject {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub parent: Option<String>,
    /// `false` скрывает объект и его поддерево из кадра, физики, звука и скриптов.
    #[serde(default = "default_active", skip_serializing_if = "is_active")]
    pub active: bool,
    /// Keeps this object and its descendants when a script loads another scene.
    #[serde(default, skip_serializing_if = "is_false")]
    pub keep_on_load: bool,
    /// Тег из `[tags]` проекта; пустая строка означает отсутствие тега.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    /// Слой `0..32` из `[layers]` проекта.
    #[serde(default, skip_serializing_if = "is_default_layer")]
    pub layer: u8,
    /// Статический объект: трансформация и родитель не меняются после загрузки. Предки тоже
    /// статические; dynamic/kinematic rigid body, character controller, animator и
    /// network transform запрещены. Основа для оптимизаций неподвижной геометрии.
    #[serde(rename = "static", default, skip_serializing_if = "is_false")]
    pub is_static: bool,
    #[serde(default)]
    pub transform: SceneTransform,
    #[serde(default)]
    pub camera: Option<CameraComponent>,
    #[serde(default)]
    pub mesh_renderer: Option<MeshRenderer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terrain: Option<TerrainComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lod_group: Option<LodGroup>,
    #[serde(default)]
    pub directional_light: Option<DirectionalLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_light: Option<PointLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot_light: Option<SpotLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projector: Option<ProjectorComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collider: Option<ColliderComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rigid_body: Option<RigidBodyComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joint: Option<JointComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character_controller: Option<CharacterControllerComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player_controller: Option<Box<PlayerControllerComponent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub npc_controller: Option<Box<NpcControllerComponent>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vision: Option<VisionComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hearing: Option<HearingComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_source: Option<AudioSourceComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_zone: Option<AudioZoneComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acoustic_shape: Option<AcousticShapeComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acoustic_probes: Option<AcousticProbesComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub animator: Option<AnimatorComponent>,
    pub particle_emitter: Option<ParticleEmitterComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volumetric_fog: Option<VolumetricFogComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reflection_probe: Option<ReflectionProbeComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decal: Option<DecalComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_identity: Option<NetworkIdentityComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_transform: Option<NetworkTransformComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_canvas: Option<UiCanvasComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spline: Option<SplineComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spline_mesh: Option<SplineMeshComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trail_renderer: Option<TrailRendererComponent>,
    #[serde(default)]
    pub lite_scripts: Vec<LiteScript>,
    #[serde(default)]
    pub heavy_scripts: Vec<HeavyScript>,
}

impl Default for SceneObject {
    /// Пустой объект активен: `bool::default()` дал бы `false`, поэтому реализация ручная.
    fn default() -> Self {
        Self {
            id: String::new(),
            name: None,
            parent: None,
            active: true,
            keep_on_load: false,
            tag: String::new(),
            layer: 0,
            is_static: false,
            transform: SceneTransform::default(),
            camera: None,
            mesh_renderer: None,
            terrain: None,
            lod_group: None,
            directional_light: None,
            point_light: None,
            spot_light: None,
            projector: None,
            environment: None,
            collider: None,
            rigid_body: None,
            joint: None,
            character_controller: None,
            player_controller: None,
            npc_controller: None,
            vision: None,
            hearing: None,
            audio_source: None,
            audio_zone: None,
            acoustic_shape: None,
            acoustic_probes: None,
            animator: None,
            particle_emitter: None,
            volumetric_fog: None,
            reflection_probe: None,
            decal: None,
            network_identity: None,
            network_transform: None,
            ui_canvas: None,
            spline: None,
            spline_mesh: None,
            trail_renderer: None,
            lite_scripts: Vec::new(),
            heavy_scripts: Vec::new(),
        }
    }
}

fn default_active() -> bool {
    true
}

fn is_active(active: &bool) -> bool {
    *active
}

fn is_default_layer(layer: &u8) -> bool {
    *layer == 0
}

/// Число слоёв проекта; `layer` объекта меньше этого значения.
pub const LAYER_COUNT: u8 = 32;

impl SceneObject {
    pub fn display_name(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.id)
    }
}

/// Shape used by a physics collider.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColliderShape {
    #[default]
    Box,
    Sphere,
    Capsule,
    ConvexMesh,
    TriangleMesh,
}

/// Collider geometry and contact material settings. Непустой `material` заменяет инлайн-поля
/// `friction` и `restitution`; `resolved_material` заполняет загрузчик из `.rvephysmat`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ColliderComponent {
    pub shape: ColliderShape,
    pub half_extents: [f32; 3],
    pub radius: f32,
    pub height: f32,
    pub offset: [f32; 3],
    pub trigger: bool,
    pub friction: f32,
    pub restitution: f32,
    #[serde(with = "option_virtual_path_serde")]
    pub material: Option<VirtualPath>,
    #[serde(skip)]
    pub resolved_material: Option<PhysicsMaterialSettings>,
}

impl Default for ColliderComponent {
    fn default() -> Self {
        Self {
            shape: ColliderShape::Box,
            half_extents: [0.5; 3],
            radius: 0.5,
            height: 1.0,
            offset: [0.0; 3],
            trigger: false,
            friction: 0.5,
            restitution: 0.0,
            material: None,
            resolved_material: None,
        }
    }
}

/// Motion type of a rigid body.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RigidBodyKind {
    Static,
    Kinematic,
    #[default]
    Dynamic,
}

/// Continuous collision detection policy for a dynamic body.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CcdMode {
    #[default]
    Auto,
    Off,
    On,
}
impl CcdMode {
    fn is_auto(&self) -> bool {
        *self == Self::Auto
    }
}

/// Body settings attached to an object with a collider.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RigidBodyComponent {
    pub kind: RigidBodyKind,
    #[serde(skip_serializing_if = "CcdMode::is_auto")]
    pub ccd: CcdMode,
    pub mass: f32,
    pub linear_damping: f32,
    pub angular_damping: f32,
    pub gravity_scale: f32,
    pub lock_rotation: bool,
}

impl Default for RigidBodyComponent {
    fn default() -> Self {
        Self {
            kind: RigidBodyKind::Dynamic,
            ccd: CcdMode::Auto,
            mass: 1.0,
            linear_damping: 0.0,
            angular_damping: 0.05,
            gravity_scale: 1.0,
            lock_rotation: false,
        }
    }
}

/// Character capsule movement settings.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterControllerComponent {
    pub radius: f32,
    pub height: f32,
    pub step_height: f32,
    pub max_slope_deg: f32,
    pub snap_distance: f32,
    pub skin: f32,
    pub push_strength: f32,
    /// Гравитация для `simple_move`; по умолчанию выключена, как у старых контроллеров.
    #[serde(default, skip_serializing_if = "is_false")]
    pub use_gravity: bool,
    #[serde(default = "one_f32", skip_serializing_if = "is_one")]
    pub gravity_scale: f32,
    #[serde(
        default = "default_jump_height",
        skip_serializing_if = "is_default_jump_height"
    )]
    pub jump_height: f32,
}

impl Default for CharacterControllerComponent {
    fn default() -> Self {
        Self {
            radius: 0.35,
            height: 1.1,
            step_height: 0.3,
            max_slope_deg: 45.0,
            snap_distance: 0.2,
            skin: 0.02,
            push_strength: 1.0,
            use_gravity: false,
            gravity_scale: 1.0,
            jump_height: default_jump_height(),
        }
    }
}

fn one_f32() -> f32 {
    1.0
}

fn default_jump_height() -> f32 {
    1.0
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_one(value: &f32) -> bool {
    *value == 1.0
}

fn is_default_jump_height(value: &f32) -> bool {
    *value == default_jump_height()
}

/// Локальная трансформация документа; углы вращения хранятся в градусах.
///
/// Позиция записывается полем `position` или, если `f32` её не передаёт, взаимно исключающим
/// полем `position_parts = { sector, offset }`; см. [`ScenePosition`].
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TransformFields", into = "TransformFields")]
pub struct SceneTransform {
    pub position: ScenePosition,
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

/// Отсутствующее поле даёт `None` через `default`, а явный `null` из JSON — ошибку.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(deserializer).map(Some)
}

/// Поля трансформации в файле, общие для [`SceneTransform`] и
/// [`crate::prefab::TransformOverride`].
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TransformFields {
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    position: Option<[f32; 3]>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    position_parts: Option<PositionParts>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) rotation: Option<[f32; 3]>,
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) scale: Option<[f32; 3]>,
}

impl TransformFields {
    pub(crate) fn new(
        position: Option<ScenePosition>,
        rotation: Option<[f32; 3]>,
        scale: Option<[f32; 3]>,
    ) -> Self {
        let (position, position_parts) = position.map_or((None, None), position_to_fields);
        Self {
            position,
            position_parts,
            rotation,
            scale,
        }
    }

    pub(crate) fn position(&self) -> Result<Option<ScenePosition>, String> {
        position_from_fields(self.position, self.position_parts)
    }
}

impl TryFrom<TransformFields> for SceneTransform {
    type Error = String;

    fn try_from(fields: TransformFields) -> Result<Self, String> {
        Ok(Self {
            position: fields.position()?.unwrap_or_default(),
            rotation: fields.rotation.unwrap_or_else(zero3),
            scale: fields.scale.unwrap_or_else(one3),
        })
    }
}

impl From<SceneTransform> for TransformFields {
    fn from(value: SceneTransform) -> Self {
        Self::new(
            Some(value.position),
            Some(value.rotation),
            Some(value.scale),
        )
    }
}

impl Default for SceneTransform {
    fn default() -> Self {
        Self {
            position: ScenePosition::ZERO,
            rotation: zero3(),
            scale: one3(),
        }
    }
}

/// Стадия экранного шейдера камеры относительно цепочки постобработки.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScreenShaderStage {
    /// HDR после TAA/FSR/DLSS, до motion blur, экспозиции, bloom и tonemap.
    BeforePost,
    /// LDR после tonemap, до FXAA, film grain и UI.
    AfterPost,
}

/// Экранный шейдер камеры: GLSL-ассет, стадия, включение и параметры `rve_param(0..16)`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScreenShaderRef {
    #[serde(with = "virtual_path_serde")]
    pub shader: VirtualPath,
    pub stage: ScreenShaderStage,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Не больше [`MAX_SCREEN_SHADER_PARAMS`] конечных чисел; недостающие считаются нулями.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<f32>,
}

/// Максимум экранных шейдеров на одну камеру.
pub const MAX_SCREEN_SHADERS: usize = 4;
/// Максимум пользовательских параметров экранного шейдера.
pub const MAX_SCREEN_SHADER_PARAMS: usize = 16;

fn default_enabled() -> bool {
    true
}

/// Ссылка на настройки камеры и выбор активной камеры сцены.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraComponent {
    #[serde(default, with = "option_virtual_path_serde")]
    pub settings: Option<VirtualPath>,
    /// Per-camera far plane, inherited from projection settings when omitted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub far: Option<f32>,
    /// Файл `.postprocess`; без него используется постобработка по умолчанию.
    #[serde(default, with = "option_virtual_path_serde")]
    pub post_process: Option<VirtualPath>,
    /// Экранные шейдеры камеры в порядке записи; не больше [`MAX_SCREEN_SHADERS`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub screen_shaders: Vec<ScreenShaderRef>,
    pub active: bool,
    /// Состояние курсора при старте сцены; действует, только если камера активна.
    #[serde(default, skip_serializing_if = "CameraCursor::is_default")]
    pub cursor: CameraCursor,
}

/// Начальное состояние курсора, которое камера задаёт при старте сцены.
///
/// Флаги независимы: `hide_on_start` только скрывает курсор, `lock_on_start` только
/// удерживает его в окне. Значения по умолчанию не записываются в сцену.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraCursor {
    pub hide_on_start: bool,
    pub lock_on_start: bool,
}

impl CameraCursor {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Экземпляр FBX, необязательная замена base-color PNG и override материала.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshRenderer {
    #[serde(with = "virtual_path_serde")]
    pub model: VirtualPath,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub texture: Option<VirtualPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<MaterialOverride>,
    /// Material asset per FBX part; empty entries keep the part's FBX material.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        with = "material_slots_serde"
    )]
    pub materials: Vec<Option<VirtualPath>>,
}

/// Модель, геометрия которой нужна мешевому коллайдеру: `model` меш-рендерера, если форма
/// коллайдера — выпуклый или треугольный меш. Одинакова для сцены, префабов и редактора.
pub fn mesh_collider_model(
    collider: Option<ColliderComponent>,
    mesh: Option<&MeshRenderer>,
) -> Option<&str> {
    let collider = collider?;
    if matches!(
        collider.shape,
        ColliderShape::ConvexMesh | ColliderShape::TriangleMesh
    ) {
        Some(mesh?.model.as_str())
    } else {
        None
    }
}

pub const MAX_LOD_LEVELS: usize = 6;

/// Доля порога, на которую метрика LOD должна отойти от него, чтобы вернуть более детальный
/// уровень: без этого запаса объект на границе уровней мерцает между ними.
pub const LOD_HYSTERESIS: f32 = 0.1;

/// Метрика, по которой `lod_group` выбирает уровень.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LodMode {
    /// Расстояние до мировой позиции объекта с поправкой на масштаб и угол обзора.
    #[default]
    Distance,
    /// Экранный размер ограничивающей сферы модели уровня 0.
    ScreenSize,
}

impl LodMode {
    fn is_distance(&self) -> bool {
        *self == Self::Distance
    }
}

/// Дополнительные уровни модели, выбираемые по расстоянию до объекта или его экранному размеру.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LodGroup {
    #[serde(default, skip_serializing_if = "LodMode::is_distance")]
    pub mode: LodMode,
    #[serde(default)]
    pub levels: Vec<LodLevel>,
    /// Дистанция отсечения; только для [`LodMode::Distance`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cull_distance: Option<f32>,
    /// Экранный размер, ниже которого объект не рисуется; только для [`LodMode::ScreenSize`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cull_screen_size: Option<f32>,
}

impl LodGroup {
    /// Порог начала уровня `rank`: 1.. — записи `levels`, следующий за ними — отсечение.
    /// У уровня 0 и у выключенного отсечения порога нет.
    fn threshold(&self, rank: usize) -> Option<f32> {
        let level = self.levels.get(rank.checked_sub(1)?);
        match self.mode {
            LodMode::Distance => level.map_or(self.cull_distance, |level| level.distance),
            LodMode::ScreenSize => level.map_or(self.cull_screen_size, |level| level.screen_size),
        }
    }

    /// Пройден ли порог уровня `rank` метрикой, если сдвинуть его к камере на долю `margin`.
    fn passed(&self, rank: usize, metric: f32, margin: f32) -> bool {
        self.threshold(rank)
            .is_some_and(|threshold| match self.mode {
                LodMode::Distance => metric >= threshold * (1.0 - margin),
                LodMode::ScreenSize => metric < threshold * (1.0 + margin),
            })
    }

    /// Выбирает уровень по метрике режима `mode`: 0 — `mesh_renderer`, 1.. — записи `levels`,
    /// `None` — объект отсечён. `previous` — выбор прошлого кадра: `None` — его нет,
    /// `Some(None)` — объект был отсечён. Переход на более дальний уровень происходит ровно на
    /// пороге, а возврат на более детальный — только когда метрика отойдёт от начала прошлого
    /// уровня на [`LOD_HYSTERESIS`].
    pub fn select_level(&self, metric: f32, previous: Option<Option<usize>>) -> Option<usize> {
        let culled = self.levels.len() + 1;
        let current = (1..=culled)
            .take_while(|&rank| self.passed(rank, metric, 0.0))
            .count();
        // Прошлый выбор от другой конфигурации группы игнорируется.
        let previous = previous.filter(|level| level.is_none_or(|level| level < culled));
        let rank = match previous.map(|level| level.unwrap_or(culled)) {
            Some(previous)
                if previous > current && self.passed(previous, metric, LOD_HYSTERESIS) =>
            {
                previous
            }
            _ => current,
        };
        (rank < culled).then_some(rank)
    }

    /// Причина отказа для порогов группы; число уровней и модели здесь не проверяются.
    pub fn threshold_problem(&self) -> Option<String> {
        let screen = self.mode == LodMode::ScreenSize;
        let foreign_level = self.levels.iter().any(|level| {
            if screen {
                level.distance.is_some()
            } else {
                level.screen_size.is_some()
            }
        });
        if screen && (foreign_level || self.cull_distance.is_some()) {
            return Some(
                "lod_group с mode = \"screen_size\" не принимает distance и cull_distance"
                    .to_owned(),
            );
        }
        if !screen && (foreign_level || self.cull_screen_size.is_some()) {
            return Some(
                "lod_group.screen_size и cull_screen_size требуют mode = \"screen_size\""
                    .to_owned(),
            );
        }
        let mut previous = if screen { f32::INFINITY } else { 0.0 };
        for index in 0..self.levels.len() {
            let valid = self.threshold(index + 1).is_some_and(|value| {
                value.is_finite()
                    && value > 0.0
                    && if screen {
                        value < previous
                    } else {
                        value > previous
                    }
            });
            if !valid {
                return Some(if screen {
                    format!(
                        "lod_group.levels[{index}].screen_size должен быть конечным, положительным и строго убывать"
                    )
                } else {
                    format!(
                        "lod_group.levels[{index}].distance должен быть конечным, положительным и строго возрастать"
                    )
                });
            }
            previous = self.threshold(index + 1).unwrap_or(previous);
        }
        match self.threshold(self.levels.len() + 1) {
            Some(cull) if screen && !(cull.is_finite() && cull > 0.0 && cull < previous) => Some(
                "lod_group.cull_screen_size должен быть конечным, положительным и меньше последнего screen_size"
                    .to_owned(),
            ),
            Some(cull) if !screen && !(cull.is_finite() && cull > previous) => Some(
                "lod_group.cull_distance должен быть конечным и больше последнего distance"
                    .to_owned(),
            ),
            _ => None,
        }
    }
}

/// Модель замены и порог её начала; `texture = None` наследует текстуру. Заполнен только порог
/// режима группы.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LodLevel {
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub texture: Option<String>,
    /// Дистанция, начиная с которой рисуется уровень.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub distance: Option<f32>,
    /// Экранный размер, ниже которого рисуется уровень.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_size: Option<f32>,
}

/// Режим обработки альфа-канала в переопределении материала.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterialAlphaMode {
    Opaque,
    Mask,
    Blend,
}

/// Необязательные замены факторов, текстур и двусторонности FBX-материала.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaterialOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_color: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metallic: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roughness: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wetness: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ripple_strength: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emissive: Option<[f32; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_mode: Option<MaterialAlphaMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alpha_cutoff: Option<f32>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub metallic_roughness_texture: Option<VirtualPath>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub normal_texture: Option<VirtualPath>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub emissive_texture: Option<VirtualPath>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub occlusion_texture: Option<VirtualPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal_scale: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occlusion_strength: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub double_sided: Option<bool>,
}

/// Цвет направленного света, ambient и необязательная проекция теней.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionalLightComponent {
    #[serde(default = "one3")]
    pub color: [f32; 3],
    #[serde(default = "default_ambient")]
    pub ambient: [f32; 3],
    #[serde(default)]
    pub shadows: bool,
    #[serde(default = "default_shadow_distance")]
    pub shadow_distance: f32,
    #[serde(default = "default_shadow_cascades")]
    pub shadow_cascades: u8,
}

/// Локальный точечный источник света.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PointLightComponent {
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    /// Запрашивает шестислойные point shadows; при range ниже минимума теней источник остаётся освещённым без тени.
    pub shadows: bool,
}

impl Default for PointLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 1.0,
            range: 10.0,
            shadows: false,
        }
    }
}

/// Локальный конический источник света, направленный вдоль мирового −Z объекта.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SpotLightComponent {
    pub color: [f32; 3],
    pub intensity: f32,
    pub range: f32,
    pub inner_angle_deg: f32,
    pub outer_angle_deg: f32,
    /// Запрашивает spot shadow; при range ниже минимума теней источник остаётся освещённым без тени.
    pub shadows: bool,
}

impl Default for SpotLightComponent {
    fn default() -> Self {
        Self {
            color: [1.0; 3],
            intensity: 1.0,
            range: 10.0,
            inner_angle_deg: 20.0,
            outer_angle_deg: 30.0,
            shadows: false,
        }
    }
}

/// Окружение сцены: Radiance HDR panorama или процедурное небо.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentComponent {
    #[serde(with = "option_virtual_path_serde")]
    pub hdr: Option<VirtualPath>,
    pub procedural: Option<ProceduralSkyComponent>,
    pub intensity: f32,
    pub skybox: bool,
}

impl Default for EnvironmentComponent {
    fn default() -> Self {
        Self {
            hdr: None,
            procedural: None,
            intensity: 1.0,
            skybox: true,
        }
    }
}

/// Параметры процедурного неба в линейном RGB.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProceduralSkyComponent {
    pub zenith_color: [f32; 3],
    pub horizon_color: [f32; 3],
    pub ground_color: [f32; 3],
    pub sun_size_deg: f32,
    pub sun_intensity: f32,
}

/// Скаляр или массив значений параметра скрипта.
#[derive(Clone, Debug, PartialEq)]
pub enum ParamValue {
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Array(Vec<ParamValue>),
    /// Scene object id, serialized as `{ object = "id" }`.
    Object(String),
    /// Asset virtual path, serialized as `{ asset = "path" }`.
    Asset(VirtualPath),
}

impl Serialize for ParamValue {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match self {
            Self::Bool(value) => serializer.serialize_bool(*value),
            Self::Int(value) => serializer.serialize_i64(*value),
            Self::Float(value) => serializer.serialize_f64(*value),
            Self::String(value) => serializer.serialize_str(value),
            Self::Object(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("object", value)?;
                map.end()
            }
            Self::Asset(value) => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("asset", value.as_str())?;
                map.end()
            }
            Self::Array(values) => {
                let mut sequence = serializer.serialize_seq(Some(values.len()))?;
                for value in values {
                    sequence.serialize_element(value)?;
                }
                sequence.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for ParamValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct ParamVisitor;

        impl<'de> Visitor<'de> for ParamVisitor {
            type Value = ParamValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter
                    .write_str("логическое значение, число, строка, массив или ссылка object/asset")
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ParamValue::Bool(value))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ParamValue::Int(value))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E>
            where
                E: de::Error,
            {
                i64::try_from(value)
                    .map(ParamValue::Int)
                    .map_err(|_| E::custom("целое число превышает i64::MAX"))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                Ok(ParamValue::Float(value))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ParamValue::String(value.to_owned()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(ParamValue::String(value))
            }

            fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
            where
                A: SeqAccess<'de>,
            {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element()? {
                    values.push(value);
                }
                Ok(ParamValue::Array(values))
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                let Some(key) = map.next_key::<String>()? else {
                    return Err(de::Error::custom("таблица параметра не может быть пустой"));
                };
                let value = map.next_value::<String>()?;
                if map.next_key::<String>()?.is_some() {
                    return Err(de::Error::custom(
                        "ссылка параметра должна содержать только один ключ",
                    ));
                }
                match key.as_str() {
                    "object" => Ok(ParamValue::Object(value)),
                    "asset" => VirtualPath::parse(&value)
                        .map(ParamValue::Asset)
                        .map_err(de::Error::custom),
                    _ => Err(de::Error::custom(
                        "таблица параметра должна содержать только object или asset",
                    )),
                }
            }
        }

        deserializer.deserialize_any(ParamVisitor)
    }
}

/// Файл скрипта для lightweight runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiteScript {
    #[serde(with = "virtual_path_serde")]
    pub path: VirtualPath,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// Начальный флаг `script:set_enabled`; `false` создаёт экземпляр выключенным.
    #[serde(default = "default_active", skip_serializing_if = "is_active")]
    pub enabled: bool,
}

/// Фабрика скрипта, зарегистрированная игровым крейтом.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeavyScript {
    pub name: String,
    #[serde(default)]
    pub params: BTreeMap<String, ParamValue>,
    /// Начальный флаг `script:set_enabled`; `false` создаёт экземпляр выключенным.
    #[serde(default = "default_active", skip_serializing_if = "is_active")]
    pub enabled: bool,
}

fn validate_transform(source: &str, object: &SceneObject) -> Result<(), SceneError> {
    for (name, values) in [
        ("position", object.transform.position.to_array()),
        ("rotation", object.transform.rotation),
        ("scale", object.transform.scale),
    ] {
        if !values.into_iter().all(f32::is_finite) {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                format!("transform.{name} должен содержать конечные числа"),
            ));
        }
    }
    Ok(())
}

/// Компоненты, которые двигают объект, несовместимы с `static`.
fn validate_static_object(source: &str, object: &SceneObject) -> Result<(), SceneError> {
    if !object.is_static {
        return Ok(());
    }
    let moving = if object
        .rigid_body
        .is_some_and(|body| body.kind != RigidBodyKind::Static)
    {
        Some("dynamic или kinematic rigid_body")
    } else if object.character_controller.is_some() {
        Some("character_controller")
    } else if object.animator.is_some() {
        Some("animator")
    } else if object.network_transform.is_some() {
        Some("network_transform")
    } else {
        None
    };
    match moving {
        Some(component) => Err(SceneError::new(
            source,
            Some(&object.id),
            format!("статический объект не может иметь {component}"),
        )),
        None => Ok(()),
    }
}

fn validate_physics_components(source: &str, object: &SceneObject) -> Result<(), SceneError> {
    if let Some(collider) = &object.collider {
        if !collider
            .half_extents
            .into_iter()
            .chain([collider.radius, collider.height])
            .all(f32::is_finite)
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider dimensions должны содержать конечные числа",
            ));
        }
        if !collider.offset.into_iter().all(f32::is_finite) {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider.offset должен содержать конечные числа",
            ));
        }
        if !collider.friction.is_finite() || collider.friction < 0.0 {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider.friction должен быть конечным и >= 0",
            ));
        }
        if !collider.restitution.is_finite() || !(0.0..=1.0).contains(&collider.restitution) {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider.restitution должен быть конечным и находиться в диапазоне [0, 1]",
            ));
        }
        let valid_dimensions = match collider.shape {
            ColliderShape::Box => collider.half_extents.into_iter().all(|value| value > 0.0),
            ColliderShape::Sphere => collider.radius > 0.0,
            ColliderShape::Capsule => collider.radius > 0.0 && collider.height > 0.0,
            ColliderShape::ConvexMesh | ColliderShape::TriangleMesh => true,
        };
        if !valid_dimensions {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider dimensions должны быть > 0 для выбранной формы",
            ));
        }
        if matches!(
            collider.shape,
            ColliderShape::ConvexMesh | ColliderShape::TriangleMesh
        ) && object.mesh_renderer.is_none()
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "collider mesh shape требует mesh_renderer",
            ));
        }
    }

    if let Some(body) = &object.rigid_body {
        if object.collider.is_none() {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "rigid_body требует collider",
            ));
        }
        if !body.mass.is_finite()
            || body.mass <= 0.0
            || !body.linear_damping.is_finite()
            || body.linear_damping < 0.0
            || !body.angular_damping.is_finite()
            || body.angular_damping < 0.0
            || !body.gravity_scale.is_finite()
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "rigid_body mass должен быть > 0, damping >= 0, а все числа конечными",
            ));
        }
        if body.kind == RigidBodyKind::Dynamic
            && object
                .collider
                .as_ref()
                .is_some_and(|collider| collider.shape == ColliderShape::TriangleMesh)
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "dynamic rigid_body несовместим с triangle_mesh",
            ));
        }
        if body.kind == RigidBodyKind::Dynamic && object.parent.is_some() {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "dynamic rigid_body должен быть корневым объектом",
            ));
        }
    }

    if let Some(controller) = &object.character_controller {
        if object.collider.is_some() || object.rigid_body.is_some() {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "character_controller несовместим с collider и rigid_body",
            ));
        }
        if ![
            controller.radius,
            controller.height,
            controller.step_height,
            controller.max_slope_deg,
            controller.snap_distance,
            controller.skin,
            controller.push_strength,
            controller.gravity_scale,
            controller.jump_height,
        ]
        .into_iter()
        .all(f32::is_finite)
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "character_controller должен содержать конечные числа",
            ));
        }
        if controller.radius <= 0.0
            || controller.height <= 0.0
            || controller.step_height < 0.0
            || !(0.0 < controller.max_slope_deg && controller.max_slope_deg < 90.0)
            || controller.snap_distance < 0.0
            || controller.skin < 0.0
            || controller.push_strength < 0.0
            || controller.gravity_scale < 0.0
            || controller.jump_height < 0.0
        {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "character_controller требует положительные radius/height, slope в (0, 90) и остальные значения >= 0",
            ));
        }
        if object.parent.is_some() {
            return Err(SceneError::new(
                source,
                Some(&object.id),
                "character_controller должен быть корневым объектом",
            ));
        }
    }

    Ok(())
}

/// Проверяет соединения. `local_only` пропускает объекты, которых в нераскрытом документе ещё
/// нет: их проверит валидация результата раскрытия.
fn validate_joints(
    document: &SceneDocument,
    object_indices: &HashMap<&str, usize>,
    local_only: bool,
) -> Result<(), SceneError> {
    let source = document.source_label();
    let body = |object: &SceneObject| {
        JointBody::new(
            object.collider.is_some(),
            object.character_controller.is_some(),
            object.rigid_body.map(|body| body.kind),
        )
    };
    for object in &document.objects {
        let Some(joint) = &object.joint else {
            continue;
        };
        problem_error(source, &object.id, joint_problem(joint))?;
        let connected = match joint.connected.as_deref() {
            None => None,
            Some(id) if id == object.id => {
                return Err(SceneError::new(
                    source,
                    Some(&object.id),
                    "joint.connected не может ссылаться на сам объект",
                ));
            }
            Some(id) => match object_indices.get(id) {
                Some(&index) => Some(body(&document.objects[index])),
                None if local_only => continue,
                None => {
                    return Err(SceneError::new(
                        source,
                        Some(&object.id),
                        format!("объект joint.connected {id:?} не существует"),
                    ));
                }
            },
        };
        problem_error(
            source,
            &object.id,
            joint_bodies_problem(body(object), connected),
        )?;
    }
    Ok(())
}

/// Переводит причину отказа общего правила (`world::*_problem`) в ошибку сцены с объектом.
fn problem_error(
    source: &str,
    object_id: &str,
    problem: Option<&'static str>,
) -> Result<(), SceneError> {
    match problem {
        Some(problem) => Err(SceneError::new(source, Some(object_id), problem)),
        None => Ok(()),
    }
}

// Правила света и окружения берутся из `world::components`, чтобы сцена, скрипты и редактор
// не расходились в проверках.

fn validate_light(
    source: &str,
    object: &SceneObject,
    light: &DirectionalLightComponent,
) -> Result<(), SceneError> {
    problem_error(
        source,
        &object.id,
        crate::world::directional_light_problem(light),
    )
}

fn validate_point_light(
    source: &str,
    object: &SceneObject,
    light: &PointLightComponent,
) -> Result<(), SceneError> {
    problem_error(source, &object.id, crate::world::point_light_problem(light))
}

fn validate_spot_light(
    source: &str,
    object: &SceneObject,
    light: &SpotLightComponent,
) -> Result<(), SceneError> {
    problem_error(source, &object.id, crate::world::spot_light_problem(light))
}

pub(crate) fn validate_environment(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    environment: &EnvironmentComponent,
) -> Result<(), SceneError> {
    if environment.hdr.is_some() == environment.procedural.is_some() {
        return Err(SceneError::new(
            source,
            Some(object_id),
            "environment должен задавать ровно один источник: hdr или procedural",
        ));
    }
    problem_error(
        source,
        object_id,
        crate::world::environment_intensity_problem(environment.intensity),
    )?;
    if let Some(path) = &environment.hdr {
        require_asset_path(source, object_id, assets, path, "HDR environment")?;
        require_extension(source, object_id, path, "hdr", "HDR environment")?;
    }
    if let Some(sky) = environment.procedural {
        problem_error(
            source,
            object_id,
            crate::world::procedural_sky_problem(&sky),
        )?;
    }
    Ok(())
}

fn validate_params(
    source: &str,
    object: &SceneObject,
    params: &BTreeMap<String, ParamValue>,
) -> Result<(), SceneError> {
    fn finite(value: &ParamValue) -> bool {
        match value {
            ParamValue::Float(value) => value.is_finite(),
            ParamValue::Array(values) => values.iter().all(finite),
            _ => true,
        }
    }
    if params.values().all(finite) {
        Ok(())
    } else {
        Err(SceneError::new(
            source,
            Some(&object.id),
            "параметры скриптов должны содержать только конечные числа",
        ))
    }
}

fn validate_raw_virtual_paths(value: &toml::Value, source: &str) -> Result<(), SceneError> {
    let mut paths = Vec::new();
    if let Some(assets) = value.get("assets").and_then(toml::Value::as_array) {
        paths.extend(assets.iter().filter_map(|asset| {
            asset
                .get("path")
                .and_then(toml::Value::as_str)
                .map(|path| (None, "assets.path", path))
        }));
    }
    if let Some(instances) = value.get("instances").and_then(toml::Value::as_array) {
        paths.extend(instances.iter().filter_map(|instance| {
            instance
                .get("prefab")
                .and_then(toml::Value::as_str)
                .map(|path| {
                    (
                        instance.get("id").and_then(toml::Value::as_str),
                        "prefab",
                        path,
                    )
                })
        }));
    }
    let Some(objects) = value.get("objects").and_then(toml::Value::as_array) else {
        return validate_raw_paths(paths, source);
    };
    for object in objects {
        let object_id = object.get("id").and_then(toml::Value::as_str);
        if let Some(renderer) = object.get("mesh_renderer").and_then(toml::Value::as_table) {
            paths.extend(["model", "texture"].into_iter().filter_map(|key| {
                renderer
                    .get(key)
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, key, path))
            }));
            paths.extend(
                renderer
                    .get("materials")
                    .and_then(toml::Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(toml::Value::as_str)
                    .filter(|path| !path.is_empty())
                    .map(|path| (object_id, "materials", path)),
            );
            if let Some(material) = renderer.get("material").and_then(toml::Value::as_table) {
                paths.extend(
                    [
                        "metallic_roughness_texture",
                        "normal_texture",
                        "emissive_texture",
                        "occlusion_texture",
                    ]
                    .into_iter()
                    .filter_map(|key| {
                        material
                            .get(key)
                            .and_then(toml::Value::as_str)
                            .map(|path| (object_id, key, path))
                    }),
                );
            }
        }
        if let Some(collider) = object.get("collider").and_then(toml::Value::as_table) {
            paths.extend(
                collider
                    .get("material")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "collider.material", path)),
            );
        }
        if let Some(terrain) = object.get("terrain").and_then(toml::Value::as_table) {
            paths.extend(
                terrain
                    .get("physics_material")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "terrain.physics_material", path)),
            );
            paths.extend(
                terrain
                    .get("terrain")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "terrain.terrain", path)),
            );
        }
        if let Some(camera) = object.get("camera").and_then(toml::Value::as_table) {
            paths.extend(
                camera
                    .get("settings")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "camera.settings", path)),
            );
            paths.extend(
                camera
                    .get("post_process")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "camera.post_process", path)),
            );
            if let Some(shaders) = camera.get("screen_shaders").and_then(toml::Value::as_array) {
                paths.extend(
                    shaders
                        .iter()
                        .filter_map(toml::Value::as_table)
                        .filter_map(|table| table.get("shader").and_then(toml::Value::as_str))
                        .map(|path| (object_id, "camera.screen_shaders.shader", path)),
                );
            }
        }
        if let Some(environment) = object.get("environment").and_then(toml::Value::as_table) {
            paths.extend(
                environment
                    .get("hdr")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "environment.hdr", path)),
            );
        }
        if let Some(group) = object.get("lod_group").and_then(toml::Value::as_table)
            && let Some(levels) = group.get("levels").and_then(toml::Value::as_array)
        {
            for level in levels {
                if let Some(level) = level.as_table() {
                    paths.extend(["model", "texture"].into_iter().filter_map(|key| {
                        level.get(key).and_then(toml::Value::as_str).map(|path| {
                            (
                                object_id,
                                if key == "model" {
                                    "lod_group.levels.model"
                                } else {
                                    "lod_group.levels.texture"
                                },
                                path,
                            )
                        })
                    }));
                }
            }
        }
        if let Some(scripts) = object.get("lite_scripts").and_then(toml::Value::as_array) {
            paths.extend(scripts.iter().filter_map(|script| {
                script
                    .get("path")
                    .and_then(toml::Value::as_str)
                    .map(|path| (object_id, "lite_script.path", path))
            }));
        }
    }
    validate_raw_paths(paths, source)
}

fn validate_raw_paths(
    paths: Vec<(Option<&str>, &str, &str)>,
    source: &str,
) -> Result<(), SceneError> {
    for (object_id, field, path) in paths {
        if VirtualPath::parse(path).is_err() {
            let path = path.strip_prefix('/').unwrap_or(path);
            return Err(SceneError::new(
                source,
                object_id,
                format!("{field} /{path}: некорректный virtual path"),
            ));
        }
    }
    Ok(())
}

pub(crate) fn require_asset_path(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    path: &VirtualPath,
    kind: &str,
) -> Result<(), SceneError> {
    if assets.contains(path) {
        Ok(())
    } else {
        Err(SceneError::new(
            source,
            Some(object_id),
            format!("{kind} /{} отсутствует в [[assets]]", path.as_str()),
        ))
    }
}

fn parse_lod_path(
    source: &str,
    object_id: &str,
    value: &str,
    field: &str,
) -> Result<VirtualPath, SceneError> {
    VirtualPath::parse(value).map_err(|_| {
        let path = value.strip_prefix('/').unwrap_or(value);
        SceneError::new(
            source,
            Some(object_id),
            format!("{field} /{path}: некорректный virtual path"),
        )
    })
}

pub(crate) fn validate_material_override(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    material: &MaterialOverride,
) -> Result<(), SceneError> {
    let invalid_factor = |field: &str| {
        SceneError::new(
            source,
            Some(object_id),
            format!("{field} должен быть конечным и находиться в диапазоне [0, 1]"),
        )
    };
    if material.base_color.is_some_and(|color| {
        color
            .into_iter()
            .any(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    }) {
        return Err(invalid_factor("material.base_color"));
    }
    if material
        .metallic
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(invalid_factor("material.metallic"));
    }
    if material
        .roughness
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(invalid_factor("material.roughness"));
    }
    if material
        .wetness
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(invalid_factor("material.wetness"));
    }
    if material
        .ripple_strength
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(invalid_factor("material.ripple_strength"));
    }
    if material.emissive.is_some_and(|color| {
        color
            .into_iter()
            .any(|value| !value.is_finite() || value < 0.0)
    }) {
        return Err(SceneError::new(
            source,
            Some(object_id),
            "material.emissive должен содержать конечные неотрицательные значения",
        ));
    }
    for (field, value) in [
        ("material.opacity", material.opacity),
        ("material.occlusion_strength", material.occlusion_strength),
    ] {
        if value.is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value)) {
            return Err(invalid_factor(field));
        }
    }
    if material
        .alpha_cutoff
        .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
    {
        return Err(invalid_factor("material.alpha_cutoff"));
    }
    if material.alpha_cutoff.is_some() && material.alpha_mode != Some(MaterialAlphaMode::Mask) {
        return Err(SceneError::new(
            source,
            Some(object_id),
            "material.alpha_cutoff разрешён только при alpha_mode = \"mask\"",
        ));
    }
    if material
        .normal_scale
        .is_some_and(|value| !value.is_finite())
    {
        return Err(SceneError::new(
            source,
            Some(object_id),
            "material.normal_scale должен быть конечным",
        ));
    }
    for (path, kind) in [
        (
            material.metallic_roughness_texture.as_ref(),
            "metallic-roughness текстура",
        ),
        (material.normal_texture.as_ref(), "normal текстура"),
        (material.emissive_texture.as_ref(), "emissive текстура"),
        (material.occlusion_texture.as_ref(), "occlusion текстура"),
    ] {
        if let Some(path) = path {
            require_asset_path(source, object_id, assets, path, kind)?;
            require_extension(source, object_id, path, "png", kind)?;
        }
    }
    Ok(())
}

/// Проверяет экранные шейдеры камеры: не больше четырёх, объявленные `.glsl` и конечные параметры
/// не длиннее шестнадцати. Общая для сцены, префабов и их override.
pub(crate) fn validate_screen_shaders(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    shaders: &[ScreenShaderRef],
) -> Result<(), SceneError> {
    if shaders.len() > MAX_SCREEN_SHADERS {
        return Err(SceneError::new(
            source,
            Some(object_id),
            format!("у камеры больше {MAX_SCREEN_SHADERS} экранных шейдеров"),
        ));
    }
    for shader in shaders {
        require_asset_path(source, object_id, assets, &shader.shader, "экранный шейдер")?;
        require_extension(source, object_id, &shader.shader, "glsl", "экранный шейдер")?;
        if shader.params.len() > MAX_SCREEN_SHADER_PARAMS {
            return Err(SceneError::new(
                source,
                Some(object_id),
                format!(
                    "экранный шейдер принимает не больше {MAX_SCREEN_SHADER_PARAMS} параметров"
                ),
            ));
        }
        if !shader.params.iter().all(|value| value.is_finite()) {
            return Err(SceneError::new(
                source,
                Some(object_id),
                "параметры экранного шейдера должны быть конечными",
            ));
        }
    }
    Ok(())
}

pub(crate) fn require_extension(
    source: &str,
    object_id: &str,
    path: &VirtualPath,
    extension: &str,
    kind: &str,
) -> Result<(), SceneError> {
    let matches = Path::new(path.as_str())
        .extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension));
    if matches {
        Ok(())
    } else {
        Err(SceneError::new(
            source,
            Some(object_id),
            format!(
                "{kind} /{} должен иметь расширение .{extension}",
                path.as_str()
            ),
        ))
    }
}

/// Модель объекта — FBX, glTF или дерево `.rvetree`.
pub(crate) fn require_model_extension(
    source: &str,
    object_id: &str,
    path: &VirtualPath,
    kind: &str,
) -> Result<(), SceneError> {
    if AssetKind::of(path.as_str()) == AssetKind::Model {
        return Ok(());
    }
    Err(SceneError::new(
        source,
        Some(object_id),
        format!(
            "{kind} /{} должен иметь расширение .fbx, .gltf, .glb или .rvetree",
            path.as_str()
        ),
    ))
}

pub(crate) fn valid_ascii_name(value: &str, hyphen: bool) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || (hyphen && byte == b'-'))
}

fn zero3() -> [f32; 3] {
    [0.0; 3]
}

fn one3() -> [f32; 3] {
    [1.0; 3]
}

fn default_ambient() -> [f32; 3] {
    [0.15; 3]
}

fn default_shadow_distance() -> f32 {
    100.0
}

fn default_shadow_cascades() -> u8 {
    crate::light::MAX_SHADOW_CASCADES
}

fn validated_world_matrices(
    document: &SceneDocument,
    indices: &HashMap<&str, usize>,
) -> Result<Vec<glam::Mat4>, SceneError> {
    let transforms = document
        .objects
        .iter()
        .map(|object| LocalTransform::from(object.transform))
        .collect::<Vec<_>>();
    let parents = document
        .objects
        .iter()
        .map(|object| {
            object
                .parent
                .as_ref()
                .map(|parent| indices[parent.as_str()])
        })
        .collect::<Vec<_>>();
    let object_ids = document
        .objects
        .iter()
        .map(|object| object.id.as_str())
        .collect::<Vec<_>>();
    calculate_world_matrices(&transforms, &parents, &object_ids, document.source_label())
        .map(|(matrices, _)| matrices)
}

pub(crate) fn camera_from_matrix(
    matrix: glam::Mat4,
    settings: CameraSettings,
) -> Option<crate::camera::Camera> {
    world_camera_from_matrix(matrix, crate::WorldPoint::default(), settings)
        .map(|camera| camera.absolute)
}

/// Камера объекта с матрицей `matrix` и точной мировой позицией `exact`.
pub(crate) fn world_camera_from_matrix(
    matrix: glam::Mat4,
    exact: crate::WorldPoint,
    settings: CameraSettings,
) -> Option<crate::WorldCamera> {
    use glam::Vec3;

    let position = matrix.transform_point3(Vec3::ZERO);
    let forward = matrix.transform_vector3(Vec3::NEG_Z);
    let up = matrix.transform_vector3(Vec3::Y);
    let forward_length = forward.length();
    let up_length = up.length();
    if !position.is_finite()
        || !forward.is_finite()
        || !up.is_finite()
        || !forward_length.is_finite()
        || forward_length <= 0.0
        || !up_length.is_finite()
        || up_length <= 0.0
    {
        return None;
    }
    let forward = forward / forward_length;
    let up = up / up_length;
    let cross_length = forward.cross(up).length();
    if !cross_length.is_finite() || cross_length < 1e-4 {
        return None;
    }
    let target = position + forward * position.length().max(1.0);
    if !target.is_finite() {
        return None;
    }
    Some(crate::WorldCamera {
        position: exact,
        forward,
        absolute: crate::camera::Camera {
            position,
            target,
            up,
            fov_narrow: settings.projection.fov_deg.to_radians(),
            near: settings.projection.near,
            far: settings.projection.far,
        },
    })
}

pub(crate) fn light_direction_from_matrix(matrix: glam::Mat4) -> Option<[f32; 3]> {
    let direction = matrix.transform_vector3(glam::Vec3::NEG_Z);
    let length = direction.length();
    if !direction.is_finite() || !length.is_finite() || length == 0.0 {
        None
    } else {
        Some((direction / length).to_array())
    }
}

pub(crate) mod virtual_path_serde {
    use engine_files::VirtualPath;
    use serde::{Deserialize, Deserializer, Serializer};

    fn parse<E>(value: String) -> Result<VirtualPath, E>
    where
        E: serde::de::Error,
    {
        let display_path = format!("/{}", value.trim_start_matches('/'));
        VirtualPath::parse(&value)
            .map_err(|_| E::custom(format!("некорректный virtual path {display_path}")))
    }

    pub fn serialize<S>(value: &VirtualPath, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&format!("/{}", value.as_str()))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<VirtualPath, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        parse(value)
    }
}

pub(crate) mod option_virtual_path_serde {
    use engine_files::VirtualPath;
    use serde::{Deserialize, Deserializer, Serializer};

    fn parse<E>(value: String) -> Result<VirtualPath, E>
    where
        E: serde::de::Error,
    {
        let display_path = format!("/{}", value.trim_start_matches('/'));
        VirtualPath::parse(&value)
            .map_err(|_| E::custom(format!("некорректный virtual path {display_path}")))
    }

    pub fn serialize<S>(value: &Option<VirtualPath>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(path) => serializer.serialize_some(&format!("/{}", path.as_str())),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<VirtualPath>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<String>::deserialize(deserializer)?
            .map(parse)
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::ScreenShaderStage;
    use super::{
        CharacterControllerComponent, ColliderComponent, LodGroup, LodLevel, LodMode,
        MAX_LOD_LEVELS, MaterialAlphaMode, ParamValue, RigidBodyComponent, SceneDocument,
    };
    use engine_files::VirtualPath;

    const VALID: &str = r#"
[[objects]]
id = "camera"
[objects.camera]

"#;

    #[test]
    fn validate_checks_a_document_changed_after_parsing() {
        let mut document = parse(VALID).unwrap();
        assert!(document.validate().is_ok());
        document.objects[0].camera.as_mut().unwrap().settings =
            Some(VirtualPath::parse("missing.camerasettings").unwrap());
        let error = document.validate().unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("camera"));
        assert!(error.message.contains("[[assets]]"));
        document.objects.clear();
        assert!(document.validate().unwrap_err().message.contains("камер"));
    }

    #[test]
    fn keep_on_load_defaults_false_and_is_valid_only_on_scene_roots() {
        let root =
            parse("[[objects]]\nid = \"root\"\nkeep_on_load = true\n[objects.camera]\n").unwrap();
        assert!(root.objects[0].keep_on_load);
        let defaulted = parse("[[objects]]\nid = \"camera\"\n[objects.camera]\n").unwrap();
        assert!(!defaulted.objects[0].keep_on_load);
        assert!(!defaulted.to_toml().unwrap().contains("keep_on_load"));
        assert!(parse(&root.to_toml().unwrap()).unwrap().objects[0].keep_on_load);
        error(
            "[[objects]]\nid = \"root\"\n[objects.camera]\n[[objects]]\nid = \"child\"\nparent = \"root\"\nkeep_on_load = true\n",
            "root object",
        );
    }

    #[test]
    fn terrain_component_requires_an_declared_static_untransformed_root_asset() {
        const ASSET: &str = "[[assets]]\npath = \"/terrain/island.rveterrain\"\n";
        let terrain = |fields: &str| {
            format!(
                "{ASSET}{VALID}[[objects]]\nid = \"terrain\"\n{fields}[objects.terrain]\nterrain = \"/terrain/island.rveterrain\"\n"
            )
        };

        let document = parse(&terrain("static = true\n")).unwrap();
        let component = document.objects[1].terrain.as_ref().unwrap();
        assert!(component.casts_shadow);
        let saved = document.to_toml().unwrap();
        assert!(!saved.contains("casts_shadow"), "{saved}");
        assert_eq!(
            parse(&saved).unwrap().objects[1].terrain,
            document.objects[1].terrain
        );

        error(&terrain(""), "статическом объекте");
        error(
            &terrain("static = true\n[objects.transform]\nrotation = [0.0, 90.0, 0.0]\n"),
            "нулевой rotation",
        );
        error(
            &terrain("static = true\n[objects.transform]\nscale = [1.0, 2.0, 1.0]\n"),
            "единичный scale",
        );
        error(
            &terrain("static = true\nkeep_on_load = true\n"),
            "keep_on_load",
        );
        let radius = |value: &str| {
            let source = terrain("static = true\n");
            format!("{source}stream_distance = {value}\n")
        };
        let document = parse(&radius("640.5")).unwrap();
        assert_eq!(
            document.objects[1]
                .terrain
                .as_ref()
                .unwrap()
                .stream_distance,
            Some(640.5)
        );
        for value in ["0.0", "-5.0", "inf", "nan"] {
            error(&radius(value), "stream_distance");
        }

        let child = format!(
            "{ASSET}{VALID}[[objects]]\nid = \"anchor\"\nstatic = true\n[objects.transform]\nscale = [2.0, 2.0, 2.0]\n[[objects]]\nid = \"terrain\"\nparent = \"anchor\"\nstatic = true\n[objects.terrain]\nterrain = \"/terrain/island.rveterrain\"\n"
        );
        error(&child, "корневом объекте");

        let missing = terrain("static = true\n").replace(ASSET, "");
        error(&missing, "[[assets]]");
        let wrong_extension = terrain("static = true\n")
            .replace("/terrain/island.rveterrain", "/terrain/island.toml");
        error(&wrong_extension, "должен иметь расширение .rveterrain");
    }

    #[test]
    fn terrain_component_is_rejected_in_prefabs() {
        let prefab = "[[assets]]\npath = \"/terrain/island.rveterrain\"\n[[objects]]\nid = \"terrain\"\nstatic = true\n[objects.terrain]\nterrain = \"/terrain/island.rveterrain\"\n";
        let error = SceneDocument::parse_prefab("prefabs/terrain.rveprefab", prefab).unwrap_err();
        assert!(
            error.message.contains("префаб не может содержать terrain"),
            "{error}"
        );
    }

    fn parse(input: &str) -> Result<SceneDocument, super::SceneError> {
        SceneDocument::parse("scenes/test.rvescene", input)
    }

    #[test]
    fn static_flag_round_trips_and_is_omitted_when_false() {
        let document = parse(&format!(
            "{VALID}[[objects]]\nid = \"rock\"\nstatic = true\n[[objects]]\nid = \"crate\"\n"
        ))
        .unwrap();
        assert!(document.objects[1].is_static);
        assert!(!document.objects[2].is_static);

        let saved = document.to_toml().unwrap();
        assert_eq!(saved.matches("static = true").count(), 1, "{saved}");
        assert!(!saved.contains("static = false"), "{saved}");
        assert_eq!(parse(&saved).unwrap().objects, document.objects);
    }

    #[test]
    fn static_object_requires_static_ancestors() {
        let scene = |parent_static: &str| {
            format!(
                "{VALID}[[objects]]\nid = \"base\"\n{parent_static}[[objects]]\nid = \"rock\"\nparent = \"base\"\nstatic = true\n"
            )
        };
        error(&scene(""), "статического объекта должен быть статическим");
        assert!(parse(&scene("static = true\n")).is_ok());
        let dynamic_child = format!(
            "{VALID}[[objects]]\nid = \"base\"\nstatic = true\n[[objects]]\nid = \"lamp\"\nparent = \"base\"\n"
        );
        assert!(
            parse(&dynamic_child).is_ok(),
            "нестатический потомок допустим"
        );
    }

    #[test]
    fn static_object_rejects_components_that_move_it() {
        let rock = |components: &str| {
            format!("{VALID}[[objects]]\nid = \"rock\"\nstatic = true\n{components}")
        };
        let collider = "[objects.collider]\n";
        error(
            &rock(&format!(
                "{collider}[objects.rigid_body]\nkind = \"dynamic\"\n"
            )),
            "dynamic или kinematic rigid_body",
        );
        error(
            &rock(&format!(
                "{collider}[objects.rigid_body]\nkind = \"kinematic\"\n"
            )),
            "dynamic или kinematic rigid_body",
        );
        assert!(
            parse(&rock(&format!(
                "{collider}[objects.rigid_body]\nkind = \"static\"\n"
            )))
            .is_ok()
        );
        assert!(parse(&rock(collider)).is_ok());
        error(
            &rock("[objects.character_controller]\n"),
            "character_controller",
        );
        error(
            &rock("[objects.network_identity]\n[objects.network_transform]\n"),
            "network_transform",
        );
    }

    fn error(input: &str, contains: &str) {
        let error = parse(input).unwrap_err();
        assert!(
            error.to_string().contains("scenes/test.rvescene"),
            "{error}"
        );
        assert!(error.to_string().contains(contains), "{error}");
    }

    fn lod_assets() -> String {
        let mut assets = String::from("[[assets]]\npath=\"/models/base.fbx\"\n");
        for index in 0..MAX_LOD_LEVELS {
            assets.push_str(&format!("[[assets]]\npath=\"/models/lod{index}.fbx\"\n"));
        }
        assets.push_str(
            "[[assets]]\npath=\"/textures/base.png\"\n[[assets]]\npath=\"/textures/lod.png\"\n",
        );
        assets
    }

    fn lod_group(distances: &[&str], cull_distance: Option<&str>) -> String {
        let mut group = String::from("[objects.lod_group]\n");
        if let Some(distance) = cull_distance {
            group.push_str(&format!("cull_distance={distance}\n"));
        }
        for (index, distance) in distances.iter().enumerate() {
            group.push_str(&format!(
                "\n[[objects.lod_group.levels]]\nmodel=\"/models/lod{index}.fbx\"\ndistance={distance}\n"
            ));
        }
        group
    }

    fn lod_scene(group: &str, mesh_renderer: bool) -> String {
        let renderer = if mesh_renderer {
            "[objects.mesh_renderer]\nmodel=\"/models/base.fbx\"\ntexture=\"/textures/base.png\"\n"
        } else {
            ""
        };
        format!(
            "{}\n{}\n[[objects]]\nid=\"mesh\"\n{}{}",
            lod_assets(),
            VALID,
            renderer,
            group
        )
    }

    #[test]
    fn valid_document_applies_defaults_and_round_trips() {
        let document = parse(VALID).unwrap();
        let camera = &document.objects[0];
        assert_eq!(camera.name.as_deref(), None);
        assert_eq!(camera.display_name(), "camera");
        assert_eq!(camera.transform.position, [0.0; 3]);
        assert_eq!(camera.transform.rotation, [0.0; 3]);
        assert_eq!(camera.transform.scale, [1.0; 3]);
        let serialized = document.to_toml().unwrap();
        assert!(parse(&serialized).is_ok(), "{serialized}");
    }

    #[test]
    fn integer_literals_are_accepted_for_transform_fields() {
        let input = VALID.replace(
            "[objects.camera]",
            "[objects.transform]\nposition = [0, 1, 0]\n[objects.camera]",
        );
        let document = parse(&input).unwrap();
        assert_eq!(document.objects[0].transform.position, [0.0, 1.0, 0.0]);
        assert!(!document.objects[0].camera.as_ref().unwrap().active);
    }

    #[test]
    fn lod_group_round_trips_and_absent_groups_keep_legacy_defaults() {
        let input = lod_scene(&lod_group(&["10.0", "20.0"], Some("40.0")), true);
        let document = parse(&input).unwrap();
        let group = document.objects[1].lod_group.as_ref().unwrap();
        assert_eq!(group.levels.len(), 2);
        assert_eq!(group.levels[0].model, "/models/lod0.fbx");
        assert_eq!(group.levels[0].texture, None);
        assert_eq!(group.cull_distance, Some(40.0));

        let serialized = document.to_toml().unwrap();
        let round_trip = parse(&serialized).unwrap();
        assert!(!serialized.contains("double_sided"), "{serialized}");
        assert_eq!(
            round_trip.objects[1].lod_group.as_ref().unwrap().levels[1].distance,
            Some(20.0)
        );
        assert!(parse(VALID).unwrap().objects[0].lod_group.is_none());
    }

    #[test]
    fn lod_group_selects_next_level_at_thresholds_and_culls_at_limit() {
        let group = LodGroup {
            levels: vec![
                LodLevel {
                    model: "/models/lod0.fbx".to_owned(),
                    texture: None,
                    distance: Some(10.0),
                    ..LodLevel::default()
                },
                LodLevel {
                    model: "/models/lod1.fbx".to_owned(),
                    texture: None,
                    distance: Some(20.0),
                    ..LodLevel::default()
                },
            ],
            cull_distance: Some(30.0),
            ..LodGroup::default()
        };
        assert_eq!(group.select_level(0.0, None), Some(0));
        assert_eq!(group.select_level(9.99, None), Some(0));
        assert_eq!(group.select_level(10.0, None), Some(1));
        assert_eq!(group.select_level(20.0, None), Some(2));
        assert_eq!(group.select_level(29.99, None), Some(2));
        assert_eq!(group.select_level(30.0, None), None);
    }

    #[test]
    fn lod_selection_returns_to_finer_level_only_below_hysteresis_band() {
        let group = LodGroup {
            levels: vec![
                LodLevel {
                    model: "/models/lod1.fbx".to_owned(),
                    texture: None,
                    distance: Some(10.0),
                    ..LodLevel::default()
                },
                LodLevel {
                    model: "/models/lod2.fbx".to_owned(),
                    texture: None,
                    distance: Some(20.0),
                    ..LodLevel::default()
                },
            ],
            cull_distance: Some(30.0),
            ..LodGroup::default()
        };
        // Без истории и при удалении выбор совпадает с порогами.
        assert_eq!(group.select_level(9.99, None), Some(0));
        assert_eq!(group.select_level(10.0, Some(Some(0))), Some(1));
        assert_eq!(group.select_level(30.0, Some(Some(2))), None);
        // Колебание у порога не возвращает детальный уровень, пока метрика в полосе 10%.
        assert_eq!(group.select_level(9.5, Some(Some(1))), Some(1));
        assert_eq!(group.select_level(9.0, Some(Some(1))), Some(1));
        assert_eq!(group.select_level(8.99, Some(Some(1))), Some(0));
        assert_eq!(group.select_level(27.5, Some(None)), None);
        assert_eq!(group.select_level(26.9, Some(None)), Some(2));
        // Резкое приближение сразу выбирает уровень по порогам.
        assert_eq!(group.select_level(5.0, Some(Some(2))), Some(0));
        // Прошлый выбор вне группы игнорируется.
        assert_eq!(group.select_level(9.5, Some(Some(5))), Some(0));
        let mut uncapped = group.clone();
        uncapped.cull_distance = None;
        assert_eq!(uncapped.select_level(25.0, Some(None)), Some(2));
    }

    #[test]
    fn lod_group_requires_a_mesh_and_one_to_six_levels() {
        error(
            &lod_scene(&lod_group(&["10.0"], None), false),
            "lod_group требует mesh_renderer",
        );
        error(&lod_scene(&lod_group(&[], None), true), "от 1 до 6 уровней");
        let seven = ["1.0", "2.0", "3.0", "4.0", "5.0", "6.0", "7.0"];
        error(
            &lod_scene(&lod_group(&seven, None), true),
            "от 1 до 6 уровней",
        );
    }

    #[test]
    fn lod_distances_must_be_finite_positive_and_strictly_ascending() {
        for distances in [
            vec!["0.0"],
            vec!["-1.0"],
            vec!["nan"],
            vec!["inf"],
            vec!["10.0", "10.0"],
            vec!["20.0", "10.0"],
        ] {
            error(
                &lod_scene(&lod_group(&distances, None), true),
                "distance должен быть конечным, положительным и строго возрастать",
            );
        }
        for cull_distance in ["10.0", "5.0", "nan", "inf"] {
            error(
                &lod_scene(&lod_group(&["10.0"], Some(cull_distance)), true),
                "cull_distance должен быть конечным и больше последнего distance",
            );
        }
    }

    fn screen_lod_group(sizes: &[&str], cull: Option<&str>) -> String {
        lod_group(sizes, cull)
            .replace(
                "[objects.lod_group]\n",
                "[objects.lod_group]\nmode=\"screen_size\"\n",
            )
            .replace("\ndistance=", "\nscreen_size=")
            .replace("cull_distance=", "cull_screen_size=")
    }

    #[test]
    fn screen_size_lod_group_round_trips_and_selects_smaller_sizes_with_hysteresis() {
        let input = lod_scene(&screen_lod_group(&["0.5", "0.2"], Some("0.05")), true);
        let document = parse(&input).unwrap();
        let group = document.objects[1].lod_group.clone().unwrap();
        assert_eq!(group.mode, LodMode::ScreenSize);
        assert_eq!(group.levels[1].screen_size, Some(0.2));
        let round_trip = parse(&document.to_toml().unwrap()).unwrap();
        assert_eq!(round_trip.objects[1].lod_group.as_ref(), Some(&group));

        // Порог принадлежит более детальному уровню: переход происходит ниже него.
        assert_eq!(group.select_level(f32::INFINITY, None), Some(0));
        assert_eq!(group.select_level(0.5, None), Some(0));
        assert_eq!(group.select_level(0.49, None), Some(1));
        assert_eq!(group.select_level(0.19, None), Some(2));
        assert_eq!(group.select_level(0.049, None), None);
        // Возврат на детальный уровень — только после роста размера на 10% выше порога.
        assert_eq!(group.select_level(0.54, Some(Some(1))), Some(1));
        assert_eq!(group.select_level(0.56, Some(Some(1))), Some(0));
        assert_eq!(group.select_level(0.054, Some(None)), None);
        assert_eq!(group.select_level(0.056, Some(None)), Some(2));
        assert_eq!(group.select_level(0.9, Some(None)), Some(0));
    }

    #[test]
    fn screen_sizes_must_be_finite_positive_and_strictly_descending() {
        for sizes in [
            vec!["0.0"],
            vec!["-1.0"],
            vec!["nan"],
            vec!["inf"],
            vec!["0.5", "0.5"],
            vec!["0.2", "0.5"],
        ] {
            error(
                &lod_scene(&screen_lod_group(&sizes, None), true),
                "screen_size должен быть конечным, положительным и строго убывать",
            );
        }
        for cull in ["0.5", "0.6", "0.0", "-0.1", "nan"] {
            error(
                &lod_scene(&screen_lod_group(&["0.5"], Some(cull)), true),
                "cull_screen_size должен быть конечным, положительным и меньше последнего screen_size",
            );
        }
    }

    #[test]
    fn lod_modes_reject_thresholds_of_the_other_mode_and_missing_thresholds() {
        let distance = lod_group(&["10.0"], None);
        let screen = screen_lod_group(&["0.5"], None);
        for group in [
            screen.replace("screen_size=0.5", "screen_size=0.5\ndistance=10.0"),
            screen.replace("\"\n\n", "\"\ncull_distance=20.0\n\n"),
        ] {
            error(&lod_scene(&group, true), "не принимает distance");
        }
        for group in [
            distance.replace("distance=10.0", "distance=10.0\nscreen_size=0.5"),
            distance.replace(
                "[objects.lod_group]",
                "[objects.lod_group]\ncull_screen_size=0.1",
            ),
        ] {
            error(&lod_scene(&group, true), "требуют mode = \"screen_size\"");
        }
        error(
            &lod_scene(&distance.replace("distance=10.0\n", ""), true),
            "levels[0].distance должен быть",
        );
        error(
            &lod_scene(&screen.replace("screen_size=0.5\n", ""), true),
            "levels[0].screen_size должен быть",
        );
        error(
            &lod_scene(&screen.replace("\"screen_size\"", "\"pixels\""), true),
            "unknown variant",
        );
    }

    #[test]
    fn lod_assets_require_declared_fbx_and_png_paths_and_reject_unknown_fields() {
        let group = lod_group(&["10.0"], None);
        let undeclared = group.replace("/models/lod0.fbx", "/models/missing.fbx");
        error(
            &lod_scene(&undeclared, true),
            "модель LOD /models/missing.fbx отсутствует в [[assets]]",
        );

        let wrong_model = group.replace("/models/lod0.fbx", "/models/lod0.obj");
        let wrong_model = format!("[[assets]]\npath=\"/models/lod0.obj\"\n{wrong_model}");
        error(&lod_scene(&wrong_model, true), "расширение .fbx");

        let wrong_texture = group.replace(
            "distance=10.0",
            "distance=10.0\ntexture=\"/textures/lod.jpg\"",
        );
        let wrong_texture = format!("[[assets]]\npath=\"/textures/lod.jpg\"\n{wrong_texture}");
        error(&lod_scene(&wrong_texture, true), "расширение .png");

        let undeclared_texture = group.replace(
            "distance=10.0",
            "distance=10.0\ntexture=\"/textures/missing.png\"",
        );
        error(
            &lod_scene(&undeclared_texture, true),
            "текстура LOD /textures/missing.png отсутствует в [[assets]]",
        );

        error(
            &lod_scene(
                &group.replace("[objects.lod_group]", "[objects.lod_group]\nextra=true"),
                true,
            ),
            "unknown field",
        );
        error(
            &lod_scene(
                &group.replace("distance=10.0", "distance=10.0\nextra=true"),
                true,
            ),
            "unknown field",
        );

        let invalid_path = group.replace("/models/lod0.fbx", "/models/../lod0.fbx");
        error(
            &lod_scene(&invalid_path, true),
            "lod_group.levels.model /models/../lod0.fbx: некорректный virtual path",
        );
    }

    #[test]
    fn unknown_fields_are_denied_at_every_schema_level() {
        let cases = [
            format!("unexpected = true\n{VALID}"),
            VALID.replace("id = \"camera\"", "id = \"camera\"\nunexpected = true"),
            format!("{VALID}\nunexpected = true"),
            format!("{VALID}\n[objects.transform]\nunexpected = true"),
            format!("{VALID}\n[objects.camera]\nunexpected = true"),
            format!("{VALID}\n[[assets]]\npath = \"/a.fbx\"\nunexpected = true"),
            format!("{VALID}\n[[objects.lite_scripts]]\npath = \"/s.lua\"\nunexpected = true"),
            format!("{VALID}\n[[objects.heavy_scripts]]\nname = \"Spin\"\nunexpected = true"),
        ];
        for input in cases {
            assert!(
                parse(&input).is_err(),
                "accepted unknown field in:\n{input}"
            );
        }
    }

    #[test]
    fn object_ids_are_unique_and_match_the_ascii_contract() {
        let duplicate = format!("{VALID}\n[[objects]]\nid = \"camera\"\n");
        error(&duplicate, "id объекта уже используется");
        for id in ["", "bad id", "a/b", "é", &"x".repeat(65)] {
            let input = VALID.replace("camera", id);
            assert!(parse(&input).is_err(), "accepted id {id:?}");
        }
    }

    #[test]
    fn parent_must_exist_and_hierarchy_must_be_acyclic() {
        let missing = VALID.replace("id = \"camera\"", "id = \"camera\"\nparent = \"lost\"");
        error(&missing, "родитель \"lost\" не существует");
        let cycle = "[[objects]]\nid = \"camera\"\nparent = \"loop\"\n[objects.camera]\n[[objects]]\nid = \"loop\"\nparent = \"camera\"\n".to_owned();
        error(&cycle, "цикл");
    }

    #[test]
    fn camera_basis_rejects_collinearity_after_parent_scale_and_rotation() {
        let scene = r#"
[[objects]]
id="camera"
parent="rig"
[objects.transform]
rotation=[45.0,0.0,0.0]
[objects.camera]

[[objects]]
id="rig"
[objects.transform]
scale=[1.0,1.0,0.0]
"#;
        let error = parse(scene).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("camera"));
        assert!(error.message.contains("неколлинеарными"));
    }

    #[test]
    fn asset_paths_are_unique_and_archive_names_are_restricted() {
        let duplicate = format!("[[assets]]\npath=\"/a.fbx\"\n[[assets]]\npath=\"a.fbx\"\n{VALID}");
        error(&duplicate, "повторяется путь ресурса");
        for archive in [
            "base",
            "Base",
            "shared",
            "SHARED",
            "bad name",
            "",
            &"a".repeat(65),
        ] {
            let input = format!("[[assets]]\npath=\"/a.fbx\"\narchive={archive:?}\n{VALID}");
            assert!(parse(&input).is_err(), "accepted archive {archive:?}");
        }
        let accepted = format!("[[assets]]\npath=\"/a.fbx\"\narchive=\"weapons_2-X\"\n{VALID}");
        assert!(parse(&accepted).is_ok());
    }

    #[test]
    fn scene_requires_a_camera_and_selects_one_explicit_active_camera() {
        assert!(parse("[[objects]]\nid=\"empty\"\n").is_err());
        let two_without_active = format!("{VALID}\n[[objects]]\nid=\"second\"\n[objects.camera]\n");
        error(&two_without_active, "одна должна иметь active = true");
        let two_with_active =
            format!("{VALID}\n[[objects]]\nid=\"second\"\n[objects.camera]\nactive = true\n");
        assert!(parse(&two_with_active).is_ok());
        let two_active = format!(
            "{}\n[[objects]]\nid=\"second\"\n[objects.camera]\nactive = true\n",
            VALID.replace("[objects.camera]", "[objects.camera]\nactive = true")
        );
        error(&two_active, "не более одной активной камеры");
        let two_lights = format!(
            "{VALID}\n[[objects]]\nid=\"sun1\"\n[objects.directional_light]\n[[objects]]\nid=\"sun2\"\n[objects.directional_light]\n"
        );
        assert!(parse(&two_lights).is_err());
    }

    #[test]
    fn collider_material_must_be_an_asset_with_rvephysmat_extension() {
        let missing = format!(
            "{VALID}\n[[objects]]\nid=\"ball\"\n[objects.collider]\nmaterial=\"/materials/ice.rvephysmat\"\n"
        );
        error(&missing, "отсутствует в [[assets]]");
        let wrong_extension = format!(
            "[[assets]]\npath=\"/materials/ice.toml\"\n{VALID}\n[[objects]]\nid=\"ball\"\n[objects.collider]\nmaterial=\"/materials/ice.toml\"\n"
        );
        error(&wrong_extension, "расширение .rvephysmat");
        let valid = format!(
            "[[assets]]\npath=\"/materials/ice.rvephysmat\"\n{VALID}\n[[objects]]\nid=\"ball\"\n[objects.collider]\nfriction=0.2\nrestitution=0.8\nmaterial=\"/materials/ice.rvephysmat\"\n"
        );
        let document = parse(&valid).unwrap();
        let collider = document
            .objects
            .iter()
            .find(|object| object.id == "ball")
            .and_then(|object| object.collider.as_ref())
            .unwrap();
        assert_eq!(
            collider.material.as_ref().map(|path| path.as_str()),
            Some("materials/ice.rvephysmat")
        );
        assert!(collider.resolved_material.is_none());
    }

    #[test]
    fn scene_documents_without_collider_material_keep_inline_friction_values() {
        let input = format!(
            "{VALID}\n[[objects]]\nid=\"ball\"\n[objects.collider]\nfriction=0.2\nrestitution=0.8\n"
        );
        let document = parse(&input).unwrap();
        let collider = document
            .objects
            .iter()
            .find(|object| object.id == "ball")
            .and_then(|object| object.collider.as_ref())
            .unwrap();
        assert!(collider.material.is_none());
        assert_eq!((collider.friction, collider.restitution), (0.2, 0.8));
    }

    #[test]
    fn component_paths_must_be_assets_with_expected_case_insensitive_extensions() {
        let missing = format!(
            "{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n"
        );
        error(&missing, "отсутствует в [[assets]]");
        let wrong_extension = format!(
            "[[assets]]\npath=\"/models/a.obj\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.obj\"\n"
        );
        error(&wrong_extension, "расширение .fbx");
        let wrong_texture = format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n[[assets]]\npath=\"/textures/a.jpg\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\ntexture=\"/textures/a.jpg\"\n"
        );
        error(&wrong_texture, "расширение .png");
        let wrong_script = format!(
            "[[assets]]\npath=\"/scripts/a.txt\"\n{VALID}\n[[objects.lite_scripts]]\npath=\"/scripts/a.txt\"\n"
        );
        error(&wrong_script, "расширение .lua");
        let missing_settings = VALID.replace(
            "[objects.camera]",
            "[objects.camera]\nsettings = \"/camera/default.camerasettings\"",
        );
        error(&missing_settings, "отсутствует в [[assets]]");
        let wrong_settings_extension = format!(
            "[[assets]]\npath=\"/camera/default.toml\"\n{}",
            VALID.replace(
                "[objects.camera]",
                "[objects.camera]\nsettings=\"/camera/default.toml\"",
            )
        );
        error(&wrong_settings_extension, "расширение .camerasettings");
        let good = format!(
            "[[assets]]\npath=\"/models/A.FBX\"\n[[assets]]\npath=\"/textures/A.PNG\"\n[[assets]]\npath=\"/scripts/a.LUA\"\n[[assets]]\npath=\"/camera/Default.CAMERAsettings\"\n{}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/A.FBX\"\ntexture=\"/textures/A.PNG\"\n[[objects.lite_scripts]]\npath=\"/scripts/a.LUA\"\n",
            VALID.replace(
                "[objects.camera]",
                "[objects.camera]\nsettings=\"/camera/Default.CAMERAsettings\"",
            )
        );
        assert!(parse(&good).is_ok());
    }

    #[test]
    fn camera_post_process_must_be_a_declared_postprocess_asset() {
        let rejects = |input: &str, expected: &str| {
            let message = parse(input).unwrap_err().to_string();
            assert!(message.contains(expected), "{message}");
        };
        let with_post_process = |path: &str| {
            VALID.replace(
                "[objects.camera]",
                &format!("[objects.camera]\npost_process=\"{path}\""),
            )
        };
        rejects(
            &with_post_process("/post/default.postprocess"),
            "отсутствует в [[assets]]",
        );
        let wrong_extension = format!(
            "[[assets]]\npath=\"/post/default.toml\"\n{}",
            with_post_process("/post/default.toml")
        );
        rejects(&wrong_extension, "расширение .postprocess");
        let good = format!(
            "[[assets]]\npath=\"/post/Default.POSTprocess\"\n{}",
            with_post_process("/post/Default.POSTprocess")
        );
        let document = parse(&good).unwrap();
        assert!(
            document.objects[0]
                .camera
                .as_ref()
                .is_some_and(|camera| camera.post_process.is_some())
        );
    }

    /// Камера с экранными шейдерами поверх `VALID`; `extra` вставляется строками после `[objects.camera]`.
    fn camera_with_screen_shaders(extra: &str) -> String {
        format!(
            "[[assets]]\npath=\"/fx/vhs.glsl\"\n[[assets]]\npath=\"/fx/crt.glsl\"\n{}",
            VALID.replace("[objects.camera]", &format!("[objects.camera]\n{extra}"))
        )
    }

    #[test]
    fn screen_shaders_parse_with_defaults_and_round_trip() {
        let document = parse(&camera_with_screen_shaders(
            "[[objects.camera.screen_shaders]]\nshader=\"/fx/vhs.glsl\"\nstage=\"after_post\"\nparams=[0.7, 0.3]\n[[objects.camera.screen_shaders]]\nshader=\"/fx/crt.glsl\"\nstage=\"before_post\"\nenabled=false",
        ))
        .unwrap();
        let shaders = &document.objects[0].camera.as_ref().unwrap().screen_shaders;
        assert_eq!(shaders.len(), 2);
        assert_eq!(shaders[0].stage, ScreenShaderStage::AfterPost);
        assert!(shaders[0].enabled, "enabled по умолчанию true");
        assert_eq!(shaders[0].params, [0.7, 0.3]);
        assert_eq!(shaders[1].stage, ScreenShaderStage::BeforePost);
        assert!(!shaders[1].enabled);
        assert!(shaders[1].params.is_empty());

        let written = document.to_toml().unwrap();
        let reparsed = parse(&written).unwrap();
        assert_eq!(
            reparsed.objects[0].camera.as_ref().unwrap().screen_shaders,
            *shaders
        );
    }

    #[test]
    fn scene_without_screen_shaders_is_written_without_the_field() {
        let document = parse(VALID).unwrap();
        let written = document.to_toml().unwrap();
        assert!(!written.contains("screen_shaders"), "{written}");
    }

    #[test]
    fn screen_shaders_reject_invalid_declarations() {
        let shader = |path: &str, params: &str| {
            format!(
                "[[objects.camera.screen_shaders]]\nshader=\"{path}\"\nstage=\"after_post\"\n{params}"
            )
        };
        let rejects = |input: String, expected: &str| {
            let message = parse(&input).unwrap_err().to_string();
            assert!(message.contains(expected), "{message}");
        };
        let five = (0..5)
            .map(|_| shader("/fx/vhs.glsl", ""))
            .collect::<String>();
        rejects(
            camera_with_screen_shaders(&five),
            "больше 4 экранных шейдеров",
        );
        let many_params = format!("params={:?}", vec![0.0_f32; 17]);
        rejects(
            camera_with_screen_shaders(&shader("/fx/vhs.glsl", &many_params)),
            "не больше 16 параметров",
        );
        rejects(
            camera_with_screen_shaders(&shader("/fx/vhs.glsl", "params=[nan]")),
            "параметры экранного шейдера должны быть конечными",
        );
        rejects(
            camera_with_screen_shaders(&shader("/fx/missing.glsl", "")),
            "отсутствует в [[assets]]",
        );
        rejects(
            camera_with_screen_shaders(&shader("/fx/vhs.glsl", "bogus=1\n")),
            "bogus",
        );
        rejects(
            camera_with_screen_shaders(
                "[[objects.camera.screen_shaders]]\nshader=\"/fx/vhs.glsl\"\nstage=\"middle\"",
            ),
            "middle",
        );
        let wrong_extension = format!(
            "[[assets]]\npath=\"/fx/vhs.txt\"\n{}",
            VALID.replace(
                "[objects.camera]",
                &format!("[objects.camera]\n{}", shader("/fx/vhs.txt", ""))
            )
        );
        rejects(wrong_extension, "расширение .glsl");
    }

    #[test]
    fn material_override_round_trips_and_legacy_mesh_renderer_defaults() {
        let input = format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n[[assets]]\npath=\"/textures/mr.png\"\n[[assets]]\npath=\"/textures/normal.png\"\n[[assets]]\npath=\"/textures/emissive.png\"\n[[assets]]\npath=\"/textures/occlusion.png\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\nbase_color=[0.2,0.4,0.6]\nmetallic=0.7\nroughness=0.3\nemissive=[2.0,0.5,4.0]\nopacity=0.65\nalpha_mode=\"mask\"\nalpha_cutoff=0.35\nocclusion_strength=0.6\nmetallic_roughness_texture=\"/textures/mr.png\"\nnormal_texture=\"/textures/normal.png\"\nemissive_texture=\"/textures/emissive.png\"\nocclusion_texture=\"/textures/occlusion.png\"\nnormal_scale=0.5\n"
        );
        let document = parse(&input).unwrap();
        let material = document.objects[1]
            .mesh_renderer
            .as_ref()
            .unwrap()
            .material
            .as_ref()
            .unwrap();
        assert_eq!(material.base_color, Some([0.2, 0.4, 0.6]));
        assert_eq!(material.metallic, Some(0.7));
        assert_eq!(material.roughness, Some(0.3));
        assert_eq!(material.emissive, Some([2.0, 0.5, 4.0]));
        assert_eq!(material.opacity, Some(0.65));
        assert_eq!(material.alpha_mode, Some(MaterialAlphaMode::Mask));
        assert_eq!(material.alpha_cutoff, Some(0.35));
        assert_eq!(material.occlusion_strength, Some(0.6));
        assert_eq!(
            material
                .metallic_roughness_texture
                .as_ref()
                .unwrap()
                .as_str(),
            "textures/mr.png"
        );
        assert_eq!(
            material.normal_texture.as_ref().unwrap().as_str(),
            "textures/normal.png"
        );
        assert_eq!(
            material.emissive_texture.as_ref().unwrap().as_str(),
            "textures/emissive.png"
        );
        assert_eq!(
            material.occlusion_texture.as_ref().unwrap().as_str(),
            "textures/occlusion.png"
        );
        assert_eq!(material.normal_scale, Some(0.5));
        assert_eq!(material.double_sided, None);

        let serialized = document.to_toml().unwrap();
        let round_trip = parse(&serialized).unwrap();
        assert_eq!(
            round_trip.objects[1]
                .mesh_renderer
                .as_ref()
                .unwrap()
                .material
                .as_ref()
                .unwrap()
                .metallic,
            Some(0.7)
        );
        assert!(!serialized.contains("material = \""), "{serialized}");

        let double_sided = parse(&format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\ndouble_sided=true\n"
        ))
        .unwrap();
        let double_sided_round_trip = parse(&double_sided.to_toml().unwrap()).unwrap();
        assert_eq!(
            double_sided_round_trip.objects[1]
                .mesh_renderer
                .as_ref()
                .unwrap()
                .material
                .as_ref()
                .unwrap()
                .double_sided,
            Some(true)
        );
        let double_sided_false = parse(&format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\ndouble_sided=false\n"
        ))
        .unwrap();
        let double_sided_false_round_trip = parse(&double_sided_false.to_toml().unwrap()).unwrap();
        assert_eq!(
            double_sided_false_round_trip.objects[1]
                .mesh_renderer
                .as_ref()
                .unwrap()
                .material
                .as_ref()
                .unwrap()
                .double_sided,
            Some(false)
        );

        let partial = parse(&format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\nroughness=0.4\n"
        ))
        .unwrap()
        .to_toml()
        .unwrap();
        assert!(partial.contains("roughness = 0.4"), "{partial}");
        assert!(!partial.contains("base_color"), "{partial}");
        assert!(!partial.contains("metallic ="), "{partial}");
        assert!(!partial.contains("normal_scale"), "{partial}");

        let legacy = parse(&format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n"
        ))
        .unwrap();
        assert!(
            legacy.objects[1]
                .mesh_renderer
                .as_ref()
                .unwrap()
                .material
                .is_none()
        );
    }

    #[test]
    fn mesh_material_slots_round_trip_empty_entries_and_validate_paths() {
        let input = format!(
            "[[assets]]\npath=\"/models/a.fbx\"\n[[assets]]\npath=\"/materials/a.rvemat\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\nmaterials=[\"\", \"/materials/a.rvemat\", \"\"]\n"
        );
        let document = parse(&input).unwrap();
        let slots = &document.objects[1]
            .mesh_renderer
            .as_ref()
            .unwrap()
            .materials;
        assert_eq!(slots.len(), 3);
        assert!(slots[0].is_none());
        assert_eq!(slots[1].as_ref().unwrap().as_str(), "materials/a.rvemat");
        assert!(slots[2].is_none());

        let serialized = document.to_toml().unwrap();
        let serialized_value: toml::Value = toml::from_str(&serialized).unwrap();
        let serialized_slots = serialized_value["objects"][1]["mesh_renderer"]["materials"]
            .as_array()
            .unwrap();
        assert_eq!(
            serialized_slots
                .iter()
                .map(toml::Value::as_str)
                .collect::<Option<Vec<_>>>()
                .unwrap(),
            ["", "/materials/a.rvemat", ""]
        );
        assert_eq!(
            parse(&serialized).unwrap().objects[1]
                .mesh_renderer
                .as_ref()
                .unwrap()
                .materials,
            *slots
        );

        error(
            &format!(
                "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\nmaterials=[\"/materials/missing.rvemat\"]\n"
            ),
            "отсутствует в [[assets]]",
        );
        error(
            &format!(
                "[[assets]]\npath=\"/models/a.fbx\"\n[[assets]]\npath=\"/materials/a.toml\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\nmaterials=[\"/materials/a.toml\"]\n"
            ),
            "расширение .rvemat",
        );
    }

    #[test]
    fn material_override_rejects_unknown_fields_out_of_range_factors_and_non_finite_scale() {
        let scene = |material: &str| {
            format!(
                "[[assets]]\npath=\"/models/a.fbx\"\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\n{material}\n"
            )
        };
        assert!(parse(&scene("unexpected=true")).is_err());
        for values in [
            "base_color=[-0.1,0.5,0.5]",
            "base_color=[0.5,1.1,0.5]",
            "base_color=[nan,0.5,0.5]",
            "metallic=-0.01",
            "metallic=1.01",
            "metallic=nan",
            "roughness=-0.01",
            "roughness=1.01",
            "roughness=inf",
            "opacity=-0.01",
            "opacity=1.01",
            "opacity=nan",
            "occlusion_strength=-0.01",
            "occlusion_strength=1.01",
            "emissive=[-0.1,0.0,0.0]",
            "emissive=[0.0,nan,0.0]",
            "normal_scale=nan",
            "normal_scale=inf",
            "alpha_mode=\"unknown\"",
            "alpha_cutoff=-0.01",
            "alpha_mode=\"blend\"\nalpha_cutoff=0.5",
            "alpha_cutoff=0.5",
        ] {
            assert!(parse(&scene(values)).is_err(), "accepted {values}");
        }
        assert!(
            parse(&scene(
                "base_color=[0,1,0.5]\nmetallic=0\nroughness=1\nnormal_scale=-2"
            ))
            .is_ok()
        );
        assert!(parse(&scene("alpha_mode=\"mask\"\nalpha_cutoff=1.0")).is_ok());
    }

    #[test]
    fn material_override_paths_must_be_valid_declared_png_assets() {
        let scene = |assets: &str, material: &str| {
            format!(
                "{assets}\n{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/a.fbx\"\n[objects.mesh_renderer.material]\n{material}\n"
            )
        };
        let model = "[[assets]]\npath=\"/models/a.fbx\"";
        error(
            &scene(model, "normal_texture=\"/textures/missing.png\""),
            "отсутствует в [[assets]]",
        );
        let wrong_extension = format!("{model}\n[[assets]]\npath=\"/textures/normal.jpg\"");
        error(
            &scene(&wrong_extension, "normal_texture=\"/textures/normal.jpg\""),
            "расширение .png",
        );
        for field in ["emissive_texture", "occlusion_texture"] {
            error(
                &scene(model, &format!("{field}=\"/textures/missing.png\"")),
                "отсутствует в [[assets]]",
            );
            let wrong_extension = format!("{model}\n[[assets]]\npath=\"/textures/map.jpg\"");
            error(
                &scene(&wrong_extension, &format!("{field}=\"/textures/map.jpg\"")),
                "расширение .png",
            );
        }
        let invalid_path = scene(model, "normal_texture=\"/textures/../normal.png\"");
        let error = parse(&invalid_path).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("normal_texture /textures/../normal.png: некорректный virtual path"),
            "{error}"
        );
    }

    #[test]
    fn transform_camera_light_and_parameter_numbers_must_be_finite() {
        for values in ["nan, 0.0, 0.0", "inf, 0.0, 0.0", "-inf,0.0,0.0"] {
            let input = VALID.replace(
                "id = \"camera\"",
                &format!("id = \"camera\"\n[objects.transform]\nposition=[{values}]"),
            );
            assert!(parse(&input).is_err(), "accepted transform {values}");
        }
        let old_camera_fields =
            VALID.replace("[objects.camera]", "[objects.camera]\nfov_deg = 60.0");
        error(&old_camera_fields, "unknown field `fov_deg`");
        let light_nan = format!(
            "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\ncolor=[nan,1.0,1.0]\n"
        );
        assert!(parse(&light_nan).is_err());
        let param_inf = format!(
            "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{speed=inf}}\n[[assets]]\npath=\"/s.lua\"\n"
        );
        assert!(parse(&param_inf).is_err());
    }

    #[test]
    fn light_defaults_shadow_settings_and_nonnegative_colors_are_checked() {
        for distance in ["0.0", "-1.0", "nan", "inf", "-inf"] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\nshadow_distance={distance}\n"
            );
            assert!(
                parse(&input).is_err(),
                "accepted shadow distance {distance}"
            );
        }
        for cascades in ["0", "5"] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\nshadow_cascades={cascades}\n"
            );
            assert!(
                parse(&input).is_err(),
                "accepted shadow cascades {cascades}"
            );
        }
        for removed_field in ["shadow_center=[0.0,0.0,0.0]", "shadow_radius=5.0"] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\n{removed_field}\n"
            );
            assert!(
                parse(&input).is_err(),
                "accepted removed field {removed_field}"
            );
        }
        let negative_color = format!(
            "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\ncolor=[1.0,-1.0,1.0]\n"
        );
        assert!(parse(&negative_color).is_err());
        let valid = parse(&format!(
            "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\n"
        ))
        .unwrap();
        let light = valid.objects[1].directional_light.unwrap();
        assert_eq!(light.color, [1.0; 3]);
        assert_eq!(light.ambient, [0.15; 3]);
        assert!(!light.shadows);
        assert_eq!(light.shadow_distance, 100.0);
        assert_eq!(light.shadow_cascades, 4);

        let shadow_enabled = parse(&format!(
            "{VALID}\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\nshadows=true\n"
        ))
        .unwrap();
        assert!(shadow_enabled.objects[1].directional_light.unwrap().shadows);
    }

    #[test]
    fn local_light_defaults_round_trip_and_validate_all_factors() {
        let input = format!(
            "{VALID}\n[[objects]]\nid=\"point\"\n[objects.point_light]\n[[objects]]\nid=\"spot\"\n[objects.spot_light]\n"
        );
        let document = parse(&input).unwrap();
        let point = document.objects[1].point_light.unwrap();
        assert_eq!(point.color, [1.0; 3]);
        assert_eq!(point.intensity, 1.0);
        assert_eq!(point.range, 10.0);
        assert!(!point.shadows);
        let spot = document.objects[2].spot_light.unwrap();
        assert_eq!(spot.color, [1.0; 3]);
        assert_eq!(spot.intensity, 1.0);
        assert_eq!(spot.range, 10.0);
        assert_eq!(spot.inner_angle_deg, 20.0);
        assert_eq!(spot.outer_angle_deg, 30.0);
        assert!(!spot.shadows);
        assert!(parse(&document.to_toml().unwrap()).is_ok());

        for field in [
            "color=[-1.0,1.0,1.0]",
            "color=[nan,1.0,1.0]",
            "intensity=-1.0",
            "intensity=inf",
            "range=0.0",
            "range=nan",
            "unknown=true",
        ] {
            let input =
                format!("{VALID}\n[[objects]]\nid=\"point\"\n[objects.point_light]\n{field}\n");
            assert!(parse(&input).is_err(), "accepted point_light.{field}");
            let input =
                format!("{VALID}\n[[objects]]\nid=\"spot\"\n[objects.spot_light]\n{field}\n");
            assert!(parse(&input).is_err(), "accepted spot_light.{field}");
        }
        for (inner, outer) in [
            ("0.0", "30.0"),
            ("31.0", "30.0"),
            ("20.0", "91.0"),
            ("nan", "30.0"),
            ("20.0", "inf"),
        ] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"spot\"\n[objects.spot_light]\ninner_angle_deg={inner}\nouter_angle_deg={outer}\n"
            );
            assert!(
                parse(&input).is_err(),
                "accepted spot cone {inner}..{outer}"
            );
        }
        assert!(parse(&format!(
            "{VALID}\n[[objects]]\nid=\"spot\"\n[objects.spot_light]\ninner_angle_deg=90.0\nouter_angle_deg=90.0\n"
        ))
        .is_ok());
    }

    #[test]
    fn local_lights_are_unlimited_and_independent_of_directional_light_limit() {
        let mut input = VALID.to_owned();
        for index in 0..40 {
            input.push_str(&format!(
                "\n[[objects]]\nid=\"point-{index}\"\n[objects.point_light]\n"
            ));
        }
        input.push_str("\n[[objects]]\nid=\"sun\"\n[objects.directional_light]\n");
        assert!(parse(&input).is_ok());
        input.push_str("\n[[objects]]\nid=\"sun2\"\n[objects.directional_light]\n");
        assert!(parse(&input).is_err());
    }

    #[test]
    fn physics_components_default_and_round_trip() {
        let document = parse(&format!(
            "{VALID}\n[[objects]]\nid=\"box\"\n[objects.collider]\n[objects.rigid_body]\n\
             [[objects]]\nid=\"player\"\n[objects.character_controller]\n"
        ))
        .unwrap();
        let box_object = &document.objects[1];
        assert_eq!(box_object.collider, Some(ColliderComponent::default()));
        assert_eq!(box_object.rigid_body, Some(RigidBodyComponent::default()));
        assert_eq!(
            box_object.character_controller, None,
            "components stay optional per object"
        );
        assert_eq!(
            document.objects[2].character_controller,
            Some(CharacterControllerComponent::default())
        );

        let round_trip = parse(&document.to_toml().unwrap()).unwrap();
        assert_eq!(round_trip.objects[1].collider, box_object.collider);
        assert_eq!(round_trip.objects[1].rigid_body, box_object.rigid_body);
        assert_eq!(
            round_trip.objects[2].character_controller,
            document.objects[2].character_controller
        );
    }

    #[test]
    fn ccd_defaults_are_omitted_and_explicit_modes_round_trip() {
        let body = "[[objects]]\nid='ball'\n[objects.collider]\n[objects.rigid_body]\n";
        for mode in ["", "ccd='auto'", "ccd='on'", "ccd='off'"] {
            let input = format!("{body}{mode}");
            let scene = parse(&format!("{VALID}{input}")).unwrap();
            let prefab = SceneDocument::parse_prefab("ball.rveprefab", &input).unwrap();
            let text = scene.to_toml().unwrap();
            assert_eq!(
                text.contains("ccd ="),
                matches!(mode, "ccd='on'" | "ccd='off'")
            );
            assert_eq!(parse(&text).unwrap().objects, scene.objects);
            let serialized = prefab.to_toml().unwrap();
            assert_eq!(
                SceneDocument::parse_prefab("ball.rveprefab", &serialized)
                    .unwrap()
                    .objects,
                prefab.objects
            );
        }
        for mode in ["true", "'always'", "2"] {
            assert!(parse(&format!("{VALID}{body}ccd={mode}")).is_err());
        }
    }

    #[test]
    fn physics_components_preserve_authored_values_in_round_trip() {
        let document = parse(&format!(
            r#"{VALID}
[[objects]]
id = "body"
[objects.collider]
shape = "capsule"
radius = 0.25
height = 0.75
offset = [1.0, 2.0, 3.0]
trigger = true
friction = 0.8
restitution = 0.5
[objects.rigid_body]
kind = "kinematic"
mass = 3.0
linear_damping = 0.1
angular_damping = 0.2
gravity_scale = -1.0
lock_rotation = true
[[objects]]
id = "player"
[objects.character_controller]
radius = 0.4
height = 1.4
step_height = 0.5
max_slope_deg = 60.0
snap_distance = 0.3
skin = 0.04
push_strength = 2.0
"#
        ))
        .unwrap();
        let round_trip = parse(&document.to_toml().unwrap()).unwrap();
        assert_eq!(round_trip.objects[1].collider, document.objects[1].collider);
        assert_eq!(
            round_trip.objects[1].rigid_body,
            document.objects[1].rigid_body
        );
        assert_eq!(
            round_trip.objects[2].character_controller,
            document.objects[2].character_controller
        );
    }

    #[test]
    fn physics_components_validate_shape_dependencies_and_body_relationships() {
        let missing_collider = format!("{VALID}\n[[objects]]\nid=\"body\"\n[objects.rigid_body]\n");
        assert!(
            parse(&missing_collider)
                .unwrap_err()
                .message
                .contains("требует collider")
        );

        for shape in ["convex_mesh", "triangle_mesh"] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.collider]\nshape=\"{shape}\"\n"
            );
            assert!(
                parse(&input)
                    .unwrap_err()
                    .message
                    .contains("требует mesh_renderer")
            );
        }

        let dynamic_triangle_mesh = format!(
            "[[assets]]\npath=\"/models/mesh.fbx\"\n{VALID}\n\
             [[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/models/mesh.fbx\"\n\
             [objects.collider]\nshape=\"triangle_mesh\"\n[objects.rigid_body]\nkind=\"dynamic\"\n"
        );
        assert!(
            parse(&dynamic_triangle_mesh)
                .unwrap_err()
                .message
                .contains("несовместим с triangle_mesh")
        );

        let character_with_collider = format!(
            "{VALID}\n[[objects]]\nid=\"player\"\n[objects.collider]\n\
             [objects.character_controller]\n"
        );
        assert!(
            parse(&character_with_collider)
                .unwrap_err()
                .message
                .contains("несовместим")
        );

        let character_with_body = format!(
            "{VALID}\n[[objects]]\nid=\"player\"\n[objects.collider]\n\
             [objects.rigid_body]\n[objects.character_controller]\n"
        );
        assert!(
            parse(&character_with_body)
                .unwrap_err()
                .message
                .contains("несовместим")
        );
    }

    #[test]
    fn physics_pose_writers_must_be_roots_but_kinematic_bodies_may_be_children() {
        let dynamic_child = format!(
            "{VALID}\n[[objects]]\nid=\"body\"\nparent=\"camera\"\n\
             [objects.collider]\n[objects.rigid_body]\nkind=\"dynamic\"\n"
        );
        assert!(
            parse(&dynamic_child)
                .unwrap_err()
                .message
                .contains("должен быть корневым")
        );

        let character_child = format!(
            "{VALID}\n[[objects]]\nid=\"player\"\nparent=\"camera\"\n\
             [objects.character_controller]\n"
        );
        assert!(
            parse(&character_child)
                .unwrap_err()
                .message
                .contains("должен быть корневым")
        );

        let kinematic_child = format!(
            "{VALID}\n[[objects]]\nid=\"platform\"\nparent=\"camera\"\n\
             [objects.collider]\n[objects.rigid_body]\nkind=\"kinematic\"\n"
        );
        assert!(parse(&kinematic_child).is_ok());
    }

    #[test]
    fn physics_components_reject_non_finite_and_out_of_range_values() {
        for collider in [
            "shape=\"box\"\nhalf_extents=[0.5, nan, 0.5]",
            "shape=\"box\"\nhalf_extents=[0.0, 0.5, 0.5]",
            "shape=\"sphere\"\nradius=0.0",
            "shape=\"capsule\"\nheight=0.0",
            "friction=inf",
            "friction=-0.1",
            "restitution=1.1",
            "offset=[0.0, 0.0, nan]",
            "unknown=true",
        ] {
            let input =
                format!("{VALID}\n[[objects]]\nid=\"shape\"\n[objects.collider]\n{collider}\n");
            assert!(
                parse(&input).is_err(),
                "accepted collider fields {collider}"
            );
        }

        for body in [
            "mass=0.0",
            "linear_damping=-1.0",
            "angular_damping=nan",
            "gravity_scale=inf",
        ] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"body\"\n[objects.collider]\n\
                 [objects.rigid_body]\n{body}\n"
            );
            assert!(parse(&input).is_err(), "accepted rigid_body.{body}");
        }

        for field in [
            "radius=0.0",
            "height=nan",
            "step_height=-0.1",
            "max_slope_deg=0.0",
            "max_slope_deg=-0.1",
            "max_slope_deg=90.0",
            "snap_distance=-0.1",
            "skin=-0.1",
            "push_strength=inf",
            "unknown=true",
        ] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"player\"\n[objects.character_controller]\n{field}\n"
            );
            assert!(
                parse(&input).is_err(),
                "accepted character_controller.{field}"
            );
        }
    }

    #[test]
    fn character_controller_gravity_fields_default_for_old_scenes_and_round_trip() {
        let old = parse(&format!(
            "{VALID}\n[[objects]]\nid=\"player\"\n[objects.character_controller]\nradius=0.5\n"
        ))
        .unwrap();
        let controller = old.objects[1].character_controller.unwrap();
        assert!(!controller.use_gravity);
        assert_eq!(controller.gravity_scale, 1.0);
        assert_eq!(controller.jump_height, 1.0);
        let saved = old.to_toml().unwrap();
        assert!(!saved.contains("use_gravity"), "{saved}");
        assert!(!saved.contains("jump_height"), "{saved}");

        let authored = parse(&format!(
            "{VALID}\n[[objects]]\nid=\"player\"\n[objects.character_controller]\n\
             use_gravity=true\ngravity_scale=2.5\njump_height=0.0\n"
        ))
        .unwrap();
        let round_trip = parse(&authored.to_toml().unwrap()).unwrap();
        assert_eq!(
            round_trip.objects[1].character_controller,
            authored.objects[1].character_controller
        );
        let controller = round_trip.objects[1].character_controller.unwrap();
        assert!(controller.use_gravity);
        assert_eq!(controller.gravity_scale, 2.5);
        assert_eq!(controller.jump_height, 0.0);

        for field in ["gravity_scale=-1.0", "jump_height=-0.5", "jump_height=nan"] {
            let input = format!(
                "{VALID}\n[[objects]]\nid=\"player\"\n[objects.character_controller]\n{field}\n"
            );
            assert!(parse(&input).is_err(), "accepted {field}");
        }
    }

    #[test]
    fn script_names_and_parameter_values_follow_their_schema() {
        let params = format!(
            "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{bool=true, int=-2, float=1.5, text=\"x\", array=[1, false, \"y\"]}}\n[[assets]]\npath=\"/s.lua\"\n[[objects.heavy_scripts]]\nname=\"Spin_2\"\nparams={{items=[1,2]}}\n"
        );
        let document = parse(&params).unwrap();
        assert_eq!(
            document.objects[0].lite_scripts[0].params["array"],
            ParamValue::Array(vec![
                ParamValue::Int(1),
                ParamValue::Bool(false),
                ParamValue::String("y".into())
            ])
        );
        let serialized = document.to_toml().unwrap();
        let round_trip = parse(&serialized).unwrap();
        assert_eq!(
            round_trip.objects[0].lite_scripts[0].params,
            document.objects[0].lite_scripts[0].params,
            "{serialized}"
        );
        for name in ["", "bad-name", "bad name", &"x".repeat(65)] {
            let input = format!("{VALID}\n[[objects.heavy_scripts]]\nname={name:?}\n");
            assert!(
                parse(&input).is_err(),
                "accepted heavy script name {name:?}"
            );
        }
        let nested_table = format!(
            "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{nested={{value=1}}}}\n[[assets]]\npath=\"/s.lua\"\n"
        );
        assert!(parse(&nested_table).is_err());
        let date = format!(
            "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{date=1979-05-27}}\n[[assets]]\npath=\"/s.lua\"\n"
        );
        let date_error = parse(&date).unwrap_err();
        assert!(
            date_error.message.contains("object или asset"),
            "{date_error}"
        );
    }

    #[test]
    fn object_and_asset_parameter_references_round_trip_and_reject_foreign_tables() {
        let input = format!(
            "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{target={{object=\"hero\"}}, texture={{asset=\"textures/hero.png\"}}}}\n[[assets]]\npath=\"/s.lua\"\n"
        );
        let document = parse(&input).unwrap();
        let params = &document.objects[0].lite_scripts[0].params;
        assert_eq!(params["target"], ParamValue::Object("hero".into()));
        assert_eq!(
            params["texture"],
            ParamValue::Asset(VirtualPath::parse("textures/hero.png").unwrap())
        );
        let serialized = document.to_toml().unwrap();
        let round_trip = parse(&serialized).unwrap();
        assert_eq!(
            round_trip.objects[0].lite_scripts[0].params, *params,
            "{serialized}"
        );
        for foreign in [
            "other=\"hero\"",
            "object=\"hero\", asset=\"x.png\"",
            "object=1",
        ] {
            let input = format!(
                "{VALID}\n[[objects.lite_scripts]]\npath=\"/s.lua\"\nparams={{target={{{foreign}}}}}\n[[assets]]\npath=\"/s.lua\"\n"
            );
            assert!(parse(&input).is_err(), "accepted {foreign}");
        }
    }

    #[test]
    fn path_errors_include_source_and_object_id() {
        let input = format!(
            "{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/missing.fbx\"\n"
        );
        let error = parse(&input).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("mesh"));
        assert!(error.to_string().contains("scenes/test.rvescene"));
        assert!(error.to_string().contains("/missing.fbx"));
        assert!(!error.to_string().contains("VirtualPath"));

        let invalid_path = format!(
            "{VALID}\n[[objects]]\nid=\"mesh\"\n[objects.mesh_renderer]\nmodel=\"/../outside.fbx\"\n"
        );
        let error = parse(&invalid_path).unwrap_err();
        assert_eq!(error.object_id.as_deref(), Some("mesh"));
        assert!(error.to_string().contains("/../outside.fbx"));
        assert!(!error.to_string().contains("\"/../outside.fbx\""));

        let invalid_asset_path = format!("[[assets]]\npath=\"assets/../bad.fbx\"\n{VALID}");
        let error = parse(&invalid_asset_path).unwrap_err();
        assert!(error.to_string().contains("/assets/../bad.fbx"));
        assert!(!error.to_string().contains("VirtualPath"));
    }

    #[test]
    fn direct_virtual_path_deserialization_uses_slash_paths_and_russian_errors() {
        let asset_error = toml::from_str::<super::SceneAsset>("path = \"a/../b\"")
            .unwrap_err()
            .to_string();
        assert!(
            asset_error.contains("некорректный virtual path /a/../b"),
            "{asset_error}"
        );
        assert!(
            !asset_error.contains("invalid virtual path"),
            "{asset_error}"
        );

        let renderer_error = toml::from_str::<super::MeshRenderer>(
            "model = \"/models/a.fbx\"\ntexture = \"textures/../a.png\"",
        )
        .unwrap_err()
        .to_string();
        assert!(
            renderer_error.contains("некорректный virtual path /textures/../a.png"),
            "{renderer_error}"
        );
        assert!(
            !renderer_error.contains("invalid virtual path"),
            "{renderer_error}"
        );
    }

    #[test]
    fn environment_sources_are_exclusive_validated_and_round_trip() {
        let hdr = r#"
[[assets]]
path="/environment/sky.hdr"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="environment"
[objects.environment]
hdr="/environment/sky.hdr"
intensity=1.5
skybox=false
"#;
        let document = SceneDocument::parse("environment.rvescene", hdr).unwrap();
        let saved = document.to_toml().unwrap();
        let reparsed = SceneDocument::parse("environment.rvescene", &saved).unwrap();
        assert_eq!(reparsed.to_toml().unwrap(), saved);

        let procedural = r#"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="environment"
[objects.environment]
[objects.environment.procedural]
zenith_color=[0.1, 0.2, 0.4]
horizon_color=[0.8, 0.7, 0.5]
ground_color=[0.1, 0.1, 0.1]
sun_size_deg=2.0
sun_intensity=4.0
"#;
        assert!(SceneDocument::parse("procedural.rvescene", procedural).is_ok());

        let empty = format!("{VALID}\n[[objects]]\nid=\"environment\"\n[objects.environment]\n");
        let error = SceneDocument::parse("empty-environment.rvescene", &empty).unwrap_err();
        assert!(error.message.contains("ровно один источник"));

        let both = format!(
            "{hdr}\n[objects.environment.procedural]\nzenith_color=[1.0,1.0,1.0]\nhorizon_color=[1.0,1.0,1.0]\nground_color=[0.0,0.0,0.0]\nsun_size_deg=1.0\nsun_intensity=1.0\n"
        );
        let error = SceneDocument::parse("both-environment.rvescene", &both).unwrap_err();
        assert!(error.message.contains("ровно один источник"));

        let bad_extension = hdr.replace("/environment/sky.hdr", "/environment/sky.png");
        let error = SceneDocument::parse("bad-extension.rvescene", &bad_extension).unwrap_err();
        assert!(error.message.contains("расширение .hdr"));
        let negative_intensity = hdr.replace("intensity=1.5", "intensity=-1.0");
        let error =
            SceneDocument::parse("bad-intensity.rvescene", &negative_intensity).unwrap_err();
        assert!(error.message.contains("environment.intensity"));
        let invalid_sun = procedural.replace("sun_size_deg=2.0", "sun_size_deg=181.0");
        let error = SceneDocument::parse("bad-sun.rvescene", &invalid_sun).unwrap_err();
        assert!(error.message.contains("sun_size_deg"));

        let two = format!(
            "{hdr}\n[[objects]]\nid=\"second\"\n[objects.environment]\nhdr=\"/environment/sky.hdr\"\n"
        );
        let error = SceneDocument::parse("two-environments.rvescene", &two).unwrap_err();
        assert!(error.message.contains("не более одного environment"));
    }

    #[test]
    fn camera_cursor_defaults_to_false_for_existing_scenes() {
        let document = parse(VALID).unwrap();
        let camera = document.objects[0].camera.as_ref().unwrap();
        assert_eq!(camera.cursor, super::CameraCursor::default());
        assert!(!camera.cursor.hide_on_start);
        assert!(!camera.cursor.lock_on_start);
    }

    #[test]
    fn camera_cursor_flags_round_trip_and_default_table_is_not_written() {
        let scene = r#"
[[objects]]
id = "camera"
[objects.camera]
active = true
[objects.camera.cursor]
hide_on_start = true
lock_on_start = true
"#;
        let document = parse(scene).unwrap();
        let cursor = document.objects[0].camera.as_ref().unwrap().cursor;
        assert!(cursor.hide_on_start && cursor.lock_on_start);
        let written = document.to_toml().unwrap();
        assert!(written.contains("[objects.camera.cursor]"), "{written}");
        let reparsed = parse(&written).unwrap();
        assert_eq!(reparsed.objects[0].camera.as_ref().unwrap().cursor, cursor);

        let mut default_cursor = document;
        default_cursor.objects[0].camera.as_mut().unwrap().cursor = Default::default();
        let written = default_cursor.to_toml().unwrap();
        assert!(!written.contains("cursor"), "{written}");
    }

    #[test]
    fn camera_cursor_rejects_unknown_fields() {
        let scene = format!("{VALID}\n[objects.camera.cursor]\nunknown = true\n");
        assert!(parse(&scene).is_err());
    }

    #[test]
    fn environment_rejects_unknown_fields_and_undeclared_assets() {
        let unknown = format!(
            "{VALID}\n[[objects]]\nid=\"environment\"\n[objects.environment]\nhdr=\"/sky.hdr\"\nunknown=true\n"
        );
        assert!(SceneDocument::parse("unknown-environment.rvescene", &unknown).is_err());
        let missing = format!(
            "{VALID}\n[[objects]]\nid=\"environment\"\n[objects.environment]\nhdr=\"/sky.hdr\"\n"
        );
        let error = SceneDocument::parse("missing-environment.rvescene", &missing).unwrap_err();
        assert!(error.message.contains("отсутствует в [[assets]]"));
    }

    #[test]
    fn max_instances_round_trips_for_prefab_assets_and_stays_absent_otherwise() {
        let input = format!(
            "[[assets]]\npath = \"/prefabs/bullet.rveprefab\"\nmax_instances = 100\n[[assets]]\npath = \"/models/crate.fbx\"\n{VALID}"
        );
        let document = parse(&input).unwrap();
        assert_eq!(document.assets[0].max_instances, Some(100));
        assert_eq!(document.assets[1].max_instances, None);
        let text = document.to_toml().unwrap();
        assert!(text.contains("max_instances = 100"), "{text}");
        assert_eq!(parse(&text).unwrap().assets, document.assets);

        let plain = parse(&format!(
            "[[assets]]\npath = \"/models/crate.fbx\"\n{VALID}"
        ))
        .unwrap()
        .to_toml()
        .unwrap();
        assert!(!plain.contains("max_instances"), "{plain}");
        assert_eq!(parse(&plain).unwrap().to_toml().unwrap(), plain);
    }

    #[test]
    fn max_instances_requires_a_prefab_and_a_positive_value() {
        for asset in [
            "path = \"/models/crate.fbx\"\nmax_instances = 3",
            "path = \"/prefabs/bullet.rveprefab\"\nmax_instances = 0",
        ] {
            let error = parse(&format!("[[assets]]\n{asset}\n{VALID}")).unwrap_err();
            assert!(error.message.contains("max_instances"), "{error}");
        }
        assert!(
            parse(&format!(
                "[[assets]]\npath = \"/prefabs/bullet.rveprefab\"\nmax_instances = -1\n{VALID}"
            ))
            .is_err()
        );
    }
}
