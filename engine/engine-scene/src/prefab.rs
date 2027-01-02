//! Префабы `.rveprefab`: экземпляры в документах, overrides и раскрытие в плоский документ.
//!
//! Префаб — документ той же схемы, что сцена, с ровно одним корнем. Экземпляр
//! `[[instances]]` вставляет раскрытое дерево префаба: корень получает id экземпляра,
//! остальные объекты — `<экземпляр>.<id в префабе>`, у вложенных — `a.b.c`.

use crate::acoustics::{
    AcousticProbesComponent, AcousticShapeComponent, validate_acoustic_probes,
    validate_acoustic_shape,
};
use crate::animation::{AnimatorComponent, validate_animator_fields};
use crate::audio::{AudioSourceComponent, validate_audio_source};
use crate::audio_zone::{AudioZoneComponent, validate_audio_zone};
use crate::character::{
    HearingComponent, NpcControllerComponent, PlayerControllerComponent, VisionComponent,
};
use crate::decal::{DecalComponent, validate_decal};
use crate::document::{
    CameraComponent, CharacterControllerComponent, ColliderComponent, DirectionalLightComponent,
    DocumentKind, EnvironmentComponent, MaterialAlphaMode, MaterialOverride, ParamValue,
    PointLightComponent, RigidBodyComponent, SceneAsset, SceneDocument, SceneError, SceneObject,
    SceneTransform, SpotLightComponent, TransformFields, mesh_collider_model,
    option_virtual_path_serde, require_asset_path, require_extension, require_model_extension,
    valid_ascii_name, validate_environment, validate_material_override, validate_screen_shaders,
    virtual_path_serde,
};
use crate::fog::{VolumetricFogComponent, validate_volumetric_fog};
use crate::joint::{JointComponent, joint_problem};
use crate::material_slots_serde;
use crate::network::{
    NetworkIdentityComponent, NetworkTransformComponent, validate_network_transform,
};
use crate::particles::{ParticleEmitterComponent, validate_particle_emitter};
use crate::physics_material::resolve_collider_material;
use crate::position::ScenePosition;
use crate::projector::{ProjectorComponent, validate_projector};
use crate::reflection_probe::{ReflectionProbeComponent, validate_reflection_probe};
use crate::ribbon::{
    SplineMeshComponent, TrailRendererComponent, validate_spline_mesh, validate_trail_renderer,
};
use crate::spline::{SplineComponent, spline_problem};
use crate::ui_canvas::{UiCanvasComponent, validate_ui_canvas};
use crate::world::{SceneWarning, topological_order};
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::rc::Rc;

/// Наибольшая глубина вложенности префабов.
pub const MAX_PREFAB_DEPTH: usize = 16;
/// Наибольшая длина раскрытого id в байтах.
pub const MAX_EXPANDED_ID_BYTES: usize = 255;
/// Расширение файла префаба.
pub const PREFAB_EXTENSION: &str = "rveprefab";

/// Экземпляр префаба в сцене или другом префабе.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefabInstance {
    /// Id корня раскрытого префаба; авторский формат `[A-Za-z0-9_-]{1,64}`.
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Любой id раскрытого документа.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    #[serde(with = "virtual_path_serde")]
    pub prefab: VirtualPath,
    /// Заменяет transform корня префаба целиком.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<SceneTransform>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<PrefabOverride>,
}

/// Разреженная замена полей одного объекта префаба. Компоненты не добавляются и не
/// удаляются: override поля отсутствующего компонента — ошибка.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrefabOverride {
    /// Id объекта в раскрытом префабе; у вложенных — через точку (`lock.bolt`).
    pub target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transform: Option<TransformOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_renderer: Option<MeshRendererOverride>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<CameraComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directional_light: Option<DirectionalLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point_light: Option<PointLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spot_light: Option<SpotLightComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub projector: Option<ProjectorComponent>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<EnvironmentComponent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lite_params: Vec<LiteParamsOverride>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub heavy_params: Vec<HeavyParamsOverride>,
}

/// Частичная замена transform: заданные поля заменяются, остальные сохраняются.
/// Позиция, как и в [`SceneTransform`], задаётся полем `position` или `position_parts`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "TransformFields", into = "TransformFields")]
pub struct TransformOverride {
    pub position: Option<ScenePosition>,
    pub rotation: Option<[f32; 3]>,
    pub scale: Option<[f32; 3]>,
}

impl TryFrom<TransformFields> for TransformOverride {
    type Error = String;

    fn try_from(fields: TransformFields) -> Result<Self, String> {
        Ok(Self {
            position: fields.position()?,
            rotation: fields.rotation,
            scale: fields.scale,
        })
    }
}

impl From<TransformOverride> for TransformFields {
    fn from(value: TransformOverride) -> Self {
        Self::new(value.position, value.rotation, value.scale)
    }
}

/// Замена модели и текстуры; материал сливается по заданным полям.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeshRendererOverride {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub model: Option<VirtualPath>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "option_virtual_path_serde"
    )]
    pub texture: Option<VirtualPath>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<MaterialOverride>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        with = "material_slots_serde::optional"
    )]
    pub materials: Option<Vec<Option<VirtualPath>>>,
}

/// Слияние `params` lite-скриптов с этим путём по ключам.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LiteParamsOverride {
    #[serde(with = "virtual_path_serde")]
    pub path: VirtualPath,
    pub params: BTreeMap<String, ParamValue>,
}

/// Слияние `params` heavy-скриптов с этим именем по ключам.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HeavyParamsOverride {
    pub name: String,
    pub params: BTreeMap<String, ParamValue>,
}

/// Откуда взят объект раскрытого документа.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectOrigin {
    /// Id экземпляра верхнего уровня в исходном документе.
    pub instance: String,
    /// Id объекта в раскрытом префабе этого экземпляра — `target` его overrides.
    pub target: String,
}

/// Результат [`expand`].
#[derive(Clone, Debug)]
pub struct Expansion {
    /// Плоский проверенный документ без экземпляров; id объектов могут содержать точки.
    pub document: SceneDocument,
    /// Все использованные файлы префабов, включая вложенные, по возрастанию.
    pub prefabs: Vec<VirtualPath>,
    /// Происхождение объектов из экземпляров верхнего уровня; собственных объектов
    /// документа здесь нет.
    pub origins: BTreeMap<String, ObjectOrigin>,
}

/// Загрузчик префаба по пути; результат должен быть разобран [`SceneDocument::parse_prefab`].
pub type PrefabLoader<'a> = dyn FnMut(&VirtualPath) -> Result<SceneDocument, SceneError> + 'a;

/// Раскрывает экземпляры документа рекурсивно и проверяет результат целиком: родителей,
/// циклы, камеры, свет и базисы. Документ без экземпляров возвращается как есть, но
/// с признаком раскрытия.
pub fn expand(
    document: &SceneDocument,
    load: &mut PrefabLoader<'_>,
) -> Result<Expansion, SceneError> {
    expand_with(document, load, None)
}

/// Как [`expand`], но overrides экземпляра `instance` не применяются. По разнице с
/// обычным раскрытием редактор вычисляет overrides этого экземпляра.
pub fn expand_without_overrides(
    document: &SceneDocument,
    instance: &str,
    load: &mut PrefabLoader<'_>,
) -> Result<Expansion, SceneError> {
    expand_with(document, load, Some(instance))
}

fn expand_with(
    document: &SceneDocument,
    load: &mut PrefabLoader<'_>,
    skip_overrides: Option<&str>,
) -> Result<Expansion, SceneError> {
    document.validate()?;
    let mut expander = Expander {
        load,
        cache: HashMap::new(),
        stack: Vec::new(),
        used: BTreeSet::new(),
    };
    let flat = expander.flatten(document, skip_overrides)?;
    let expanded = SceneDocument {
        wind: document.wind,
        navigation: document.navigation,
        assets: flat.assets,
        objects: flat.objects,
        instances: Vec::new(),
        source_label: document.source_label.clone(),
        kind: document.kind,
        expanded: true,
        instance_roots: flat.instance_roots,
    };
    expanded.validate()?;
    Ok(Expansion {
        document: expanded,
        prefabs: expander.used.into_iter().collect(),
        origins: flat.origins,
    })
}

/// Применяет override к объекту. Ошибка — override поля компонента, которого нет.
pub fn apply_override(object: &mut SceneObject, change: &PrefabOverride) -> Result<(), String> {
    if let Some(name) = &change.name {
        object.name = (!name.is_empty()).then(|| name.clone());
    }
    if let Some(transform) = change.transform {
        let target = &mut object.transform;
        target.position = transform.position.unwrap_or(target.position);
        target.rotation = transform.rotation.unwrap_or(target.rotation);
        target.scale = transform.scale.unwrap_or(target.scale);
    }
    if let Some(mesh) = &change.mesh_renderer {
        let target = object
            .mesh_renderer
            .as_mut()
            .ok_or("override mesh_renderer: у объекта нет mesh_renderer")?;
        if let Some(model) = &mesh.model {
            target.model = model.clone();
        }
        if let Some(texture) = &mesh.texture {
            target.texture = Some(texture.clone());
        }
        if let Some(material) = &mesh.material {
            let merged = target
                .material
                .get_or_insert_with(MaterialOverride::default);
            merge_material(merged, material);
        }
        if let Some(materials) = &mesh.materials {
            target.materials = materials.clone();
        }
    }
    if let Some(camera) = &change.camera {
        let target = object
            .camera
            .as_mut()
            .ok_or("override camera: у объекта нет camera")?;
        *target = camera.clone();
    }
    if let Some(light) = change.directional_light {
        let target = object
            .directional_light
            .as_mut()
            .ok_or("override directional_light: у объекта нет directional_light")?;
        *target = light;
    }
    if let Some(light) = change.point_light {
        let target = object
            .point_light
            .as_mut()
            .ok_or("override point_light: у объекта нет point_light")?;
        *target = light;
    }
    if let Some(light) = change.spot_light {
        let target = object
            .spot_light
            .as_mut()
            .ok_or("override spot_light: у объекта нет spot_light")?;
        *target = light;
    }
    if let Some(projector) = &change.projector {
        let target = object
            .projector
            .as_mut()
            .ok_or("override projector: у объекта нет projector")?;
        *target = projector.clone();
    }
    if let Some(collider) = change.collider.clone() {
        let target = object
            .collider
            .as_mut()
            .ok_or("override collider: у объекта нет collider")?;
        *target = collider;
    }
    if let Some(body) = change.rigid_body {
        let target = object
            .rigid_body
            .as_mut()
            .ok_or("override rigid_body: у объекта нет rigid_body")?;
        *target = body;
    }
    if let Some(joint) = &change.joint {
        let target = object
            .joint
            .as_mut()
            .ok_or("override joint: у объекта нет joint")?;
        *target = joint.clone();
    }
    if let Some(spline) = &change.spline {
        let target = object
            .spline
            .as_mut()
            .ok_or("override spline: у объекта нет spline")?;
        *target = spline.clone();
    }
    if let Some(mesh) = &change.spline_mesh {
        let target = object
            .spline_mesh
            .as_mut()
            .ok_or("override spline_mesh: у объекта нет spline_mesh")?;
        *target = mesh.clone();
    }
    if let Some(trail) = &change.trail_renderer {
        let target = object
            .trail_renderer
            .as_mut()
            .ok_or("override trail_renderer: у объекта нет trail_renderer")?;
        *target = trail.clone();
    }
    if let Some(controller) = change.character_controller {
        let target = object
            .character_controller
            .as_mut()
            .ok_or("override character_controller: у объекта нет character_controller")?;
        *target = controller;
    }
    if let Some(value) = &change.player_controller {
        *object
            .player_controller
            .as_mut()
            .ok_or("override player_controller: у объекта нет player_controller")? = value.clone();
    }
    if let Some(value) = &change.npc_controller {
        *object
            .npc_controller
            .as_mut()
            .ok_or("override npc_controller: у объекта нет npc_controller")? = value.clone();
    }
    if let Some(value) = change.vision {
        *object
            .vision
            .as_mut()
            .ok_or("override vision: у объекта нет vision")? = value;
    }
    if let Some(value) = change.hearing {
        *object
            .hearing
            .as_mut()
            .ok_or("override hearing: у объекта нет hearing")? = value;
    }
    if let Some(audio) = &change.audio_source {
        let target = object
            .audio_source
            .as_mut()
            .ok_or("override audio_source: у объекта нет audio_source")?;
        *target = audio.clone();
    }
    if let Some(zone) = &change.audio_zone {
        let target = object
            .audio_zone
            .as_mut()
            .ok_or("override audio_zone: у объекта нет audio_zone")?;
        *target = zone.clone();
    }
    if let Some(shape) = &change.acoustic_shape {
        let target = object
            .acoustic_shape
            .as_mut()
            .ok_or("override acoustic_shape: у объекта нет acoustic_shape")?;
        *target = shape.clone();
    }
    if let Some(probes) = change.acoustic_probes {
        let target = object
            .acoustic_probes
            .as_mut()
            .ok_or("override acoustic_probes: у объекта нет acoustic_probes")?;
        *target = probes;
    }
    if let Some(animator) = &change.animator {
        let target = object
            .animator
            .as_mut()
            .ok_or("override animator: у объекта нет animator")?;
        *target = animator.clone();
    }
    if let Some(emitter) = &change.particle_emitter {
        let target = object
            .particle_emitter
            .as_mut()
            .ok_or("override particle_emitter: у объекта нет particle_emitter")?;
        *target = emitter.clone();
    }
    if let Some(fog) = change.volumetric_fog {
        let target = object
            .volumetric_fog
            .as_mut()
            .ok_or("override volumetric_fog: у объекта нет volumetric_fog")?;
        *target = fog;
    }
    if let Some(decal) = &change.decal {
        let target = object
            .decal
            .as_mut()
            .ok_or("override decal: у объекта нет decal")?;
        *target = decal.clone();
    }
    if let Some(probe) = change.reflection_probe {
        let target = object
            .reflection_probe
            .as_mut()
            .ok_or("override reflection_probe: у объекта нет reflection_probe")?;
        *target = probe;
    }
    if let Some(identity) = change.network_identity {
        let target = object
            .network_identity
            .as_mut()
            .ok_or("override network_identity: у объекта нет network_identity")?;
        *target = identity;
    }
    if let Some(transform) = change.network_transform {
        let target = object
            .network_transform
            .as_mut()
            .ok_or("override network_transform: у объекта нет network_transform")?;
        *target = transform;
    }
    if let Some(canvas) = &change.ui_canvas {
        let target = object
            .ui_canvas
            .as_mut()
            .ok_or("override ui_canvas: у объекта нет ui_canvas")?;
        *target = canvas.clone();
    }
    if let Some(environment) = &change.environment {
        let target = object
            .environment
            .as_mut()
            .ok_or("override environment: у объекта нет environment")?;
        *target = environment.clone();
    }
    for params in &change.lite_params {
        let mut found = false;
        for script in &mut object.lite_scripts {
            if script.path == params.path {
                script.params.extend(params.params.clone());
                found = true;
            }
        }
        if !found {
            return Err(format!(
                "override lite_params: у объекта нет lite-скрипта /{}",
                params.path.as_str()
            ));
        }
    }
    for params in &change.heavy_params {
        let mut found = false;
        for script in &mut object.heavy_scripts {
            if script.name == params.name {
                script.params.extend(params.params.clone());
                found = true;
            }
        }
        if !found {
            return Err(format!(
                "override heavy_params: у объекта нет heavy-скрипта {:?}",
                params.name
            ));
        }
    }
    Ok(())
}

fn merge_material(target: &mut MaterialOverride, change: &MaterialOverride) {
    if change.base_color.is_some() {
        target.base_color = change.base_color;
    }
    if change.metallic.is_some() {
        target.metallic = change.metallic;
    }
    if change.roughness.is_some() {
        target.roughness = change.roughness;
    }
    if change.wetness.is_some() {
        target.wetness = change.wetness;
    }
    if change.ripple_strength.is_some() {
        target.ripple_strength = change.ripple_strength;
    }
    if change.emissive.is_some() {
        target.emissive = change.emissive;
    }
    if change.opacity.is_some() {
        target.opacity = change.opacity;
    }
    if change.alpha_mode.is_some() {
        target.alpha_mode = change.alpha_mode;
        if change.alpha_mode != Some(MaterialAlphaMode::Mask) {
            target.alpha_cutoff = None;
        }
    }
    if change.alpha_cutoff.is_some() {
        target.alpha_cutoff = change.alpha_cutoff;
    }
    if change.metallic_roughness_texture.is_some() {
        target.metallic_roughness_texture = change.metallic_roughness_texture.clone();
    }
    if change.normal_texture.is_some() {
        target.normal_texture = change.normal_texture.clone();
    }
    if change.emissive_texture.is_some() {
        target.emissive_texture = change.emissive_texture.clone();
    }
    if change.occlusion_texture.is_some() {
        target.occlusion_texture = change.occlusion_texture.clone();
    }
    if change.normal_scale.is_some() {
        target.normal_scale = change.normal_scale;
    }
    if change.occlusion_strength.is_some() {
        target.occlusion_strength = change.occlusion_strength;
    }
    if change.double_sided.is_some() {
        target.double_sided = change.double_sided;
    }
}

/// Синтетический экземпляр, через который раскрывается шаблон spawn.
const TEMPLATE_INSTANCE: &str = "template";

/// Префаб, готовый к [`crate::World::spawn`]. Объекты хранятся с id относительно корня:
/// корень — пустой id, дети — `a.b`.
#[derive(Clone, Debug)]
pub struct PrefabTemplate {
    pub(crate) stem: String,
    assets: Vec<SceneAsset>,
    pub(crate) objects: Vec<SceneObject>,
    /// Индекс родителя каждого объекта в `objects`.
    pub(crate) parents: Vec<Option<usize>>,
    /// Индексы `objects` в порядке «родитель раньше потомка».
    pub(crate) order: Vec<usize>,
    pub(crate) root: usize,
    /// Индекс корня ближайшего объемлющего экземпляра префаба для каждого объекта:
    /// корень вложенного экземпляра или `root`.
    pub(crate) instance_roots: Vec<usize>,
    /// Причина, по которой префаб нельзя заспавнить; `None`, если ограничений нет.
    spawn_rejection: Option<SceneError>,
    precision_warning: Option<SceneWarning>,
}

/// Предупреждения о точности позиций за одну загрузку: раскрытая сцена и шаблоны для spawn.
/// Шаблон, экземпляры которого уже вошли в предупреждение сцены (`instanced`), не повторяется.
pub fn precision_warnings<'a>(
    document: &SceneDocument,
    templates: impl IntoIterator<Item = (&'a str, &'a PrefabTemplate)>,
    instanced: &[VirtualPath],
) -> Vec<SceneWarning> {
    let scene = document.precision_warning();
    let reported = |path: &str| {
        scene.is_some() && instanced.iter().any(|instanced| instanced.as_str() == path)
    };
    let templates = templates
        .into_iter()
        .filter(|(path, _)| !reported(path))
        .filter_map(|(_, template)| template.precision_warning().cloned())
        .collect::<Vec<_>>();
    scene.into_iter().chain(templates).collect()
}

impl PrefabTemplate {
    /// Раскрывает префаб `path` и проверяет его структуру. `read_text` читает текст
    /// `.rveprefab` по виртуальному пути, в том числе вложенных префабов.
    ///
    /// Ошибка возвращается только для префаба, который не читается, не разбирается или
    /// структурно неверен. Ограничения spawn-префаба проверяет [`Self::check_spawnable`]:
    /// префаб с камерой или окружением допустим как экземпляр сцены.
    pub fn load(
        path: &VirtualPath,
        read_text: &mut dyn FnMut(&VirtualPath) -> Result<String, String>,
    ) -> Result<Self, SceneError> {
        let document = SceneDocument {
            wind: None,
            navigation: None,
            assets: vec![SceneAsset {
                path: path.clone(),
                archive: None,
                max_instances: None,
                auto_character: false,
            }],
            objects: Vec::new(),
            instances: vec![PrefabInstance {
                id: TEMPLATE_INSTANCE.to_owned(),
                name: None,
                parent: None,
                prefab: path.clone(),
                transform: None,
                overrides: Vec::new(),
            }],
            source_label: format!("/{}", path.as_str()),
            kind: DocumentKind::Prefab,
            expanded: false,
            instance_roots: Default::default(),
        };
        let mut load = |child: &VirtualPath| -> Result<SceneDocument, SceneError> {
            let label = format!("/{}", child.as_str());
            let text =
                read_text(child).map_err(|message| SceneError::new(&label, None, message))?;
            SceneDocument::parse_prefab(label, &text)
        };
        let expanded = expand(&document, &mut load)?.document;
        let label = expanded.source_label().to_owned();
        let spawn_rejection = spawn_rejection(&expanded.objects, &label);
        let precision_warning = expanded.precision_warning().map(|mut warning| {
            warning.object_id = local_id(&warning.object_id).to_owned();
            warning
        });

        let index_of = expanded
            .objects
            .iter()
            .enumerate()
            .map(|(index, object)| (object.id.as_str(), index))
            .collect::<HashMap<_, _>>();
        let parents = expanded
            .objects
            .iter()
            .map(|object| object.parent.as_deref().map(|parent| index_of[parent]))
            .collect::<Vec<_>>();
        let ids = expanded
            .objects
            .iter()
            .map(|object| object.id.as_str())
            .collect::<Vec<_>>();
        let order = topological_order(&parents, &ids, &label)?;
        let root = parents
            .iter()
            .position(Option::is_none)
            .expect("проверенный префаб имеет корень");
        let instance_roots = expanded
            .objects
            .iter()
            .map(|object| {
                expanded
                    .instance_roots
                    .get(&object.id)
                    .map_or(root, |instance| index_of[instance.as_str()])
            })
            .collect();
        let objects = expanded
            .objects
            .iter()
            .map(|object| {
                let mut object = SceneObject {
                    id: local_id(&object.id).to_owned(),
                    parent: object
                        .parent
                        .as_deref()
                        .map(|parent| local_id(parent).to_owned()),
                    ..object.clone()
                };
                remap_object_refs(&mut object, |reference| {
                    reference
                        .strip_prefix(TEMPLATE_INSTANCE)
                        .and_then(|rest| rest.strip_prefix('.'))
                        .map(|local| format!("__template.{local}"))
                        .or_else(|| {
                            (reference == TEMPLATE_INSTANCE).then(|| "__template".to_owned())
                        })
                });
                object
            })
            .collect();
        let stem = Path::new(path.as_str())
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_owned();
        Ok(Self {
            stem,
            assets: expanded.assets,
            objects,
            parents,
            order,
            root,
            instance_roots,
            spawn_rejection,
            precision_warning,
        })
    }

    /// Проверяет, что префаб допустим для spawn: в нём нет camera, directional_light,
    /// environment или terrain. Dynamic rigid body и character controller допускаются только у корня:
    /// это уже проверяет валидация документа при [`Self::load`]. Ошибка не означает, что
    /// префаб нельзя использовать как экземпляр сцены.
    pub fn check_spawnable(&self) -> Result<(), SceneError> {
        self.spawn_rejection.clone().map_or(Ok(()), Err)
    }

    /// Предупреждение о точности позиций раскрытого префаба, посчитанное при [`Self::load`];
    /// см. [`SceneDocument::precision_warning`]. Id объекта указан относительно корня, у корня
    /// он пустой.
    pub fn precision_warning(&self) -> Option<&SceneWarning> {
        self.precision_warning.as_ref()
    }

    /// Читает `.rvephysmat` коллайдеров объектов шаблона и заполняет их разрешённые материалы.
    pub fn resolve_physics_materials(
        &mut self,
        read: &mut dyn FnMut(&VirtualPath) -> Result<String, String>,
    ) -> Result<(), SceneError> {
        let mut cache = BTreeMap::new();
        for object in &mut self.objects {
            if let Some(collider) = object.collider.as_mut() {
                resolve_collider_material(collider, &self.stem, &object.id, read, &mut cache)?;
            }
        }
        Ok(())
    }

    /// Ресурсы шаблона, включая ресурсы вложенных префабов.
    pub fn assets(&self) -> &[SceneAsset] {
        &self.assets
    }

    /// Объекты шаблона с id относительно корня; корень — объект без `parent`.
    pub fn objects(&self) -> &[SceneObject] {
        &self.objects
    }

    /// Пути моделей мешевых коллайдеров объектов шаблона: без повторов, по возрастанию пути.
    /// Остальные модели шаблона нужны только для отрисовки.
    pub fn mesh_collider_models(&self) -> BTreeSet<&str> {
        self.objects
            .iter()
            .filter_map(|object| {
                mesh_collider_model(object.collider.clone(), object.mesh_renderer.as_ref())
            })
            .collect()
    }

    /// Имя файла префаба без расширения: основа для генерируемых id.
    pub(crate) fn stem(&self) -> &str {
        &self.stem
    }
}

/// Id объекта относительно корня шаблона: корень — пустой, дети — `a.b`.
fn local_id(expanded: &str) -> &str {
    expanded
        .strip_prefix(TEMPLATE_INSTANCE)
        .and_then(|rest| rest.strip_prefix('.'))
        .unwrap_or("")
}

/// Первый объект раскрытого префаба, который запрещён для spawn.
fn spawn_rejection(objects: &[SceneObject], label: &str) -> Option<SceneError> {
    objects.iter().find_map(|object| {
        let forbidden = if object.camera.is_some() {
            "camera"
        } else if object.directional_light.is_some() {
            "directional_light"
        } else if object.environment.is_some() {
            "environment"
        } else if object.terrain.is_some() {
            "terrain"
        } else {
            return None;
        };
        let local = local_id(&object.id);
        Some(SceneError::new(
            label,
            (!local.is_empty()).then_some(local),
            format!("spawn-префаб не может содержать {forbidden}"),
        ))
    })
}

/// Раскрытый id: сегменты `[A-Za-z0-9_-]{1,64}` через точку, всего до 255 байт.
pub fn valid_expanded_id(id: &str) -> bool {
    id.len() <= MAX_EXPANDED_ID_BYTES
        && id.split('.').all(|segment| valid_ascii_name(segment, true))
}

/// Локальные правила `[[instances]]`: формат, уникальность id, объявленный префаб и
/// корректность overrides. Глобальные правила проверяются на раскрытом документе.
pub(crate) fn validate_instances(
    document: &SceneDocument,
    assets: &HashSet<VirtualPath>,
    object_ids: &HashMap<&str, usize>,
) -> Result<(), SceneError> {
    let source = document.source_label();
    let mut ids = HashSet::with_capacity(document.instances.len());
    for instance in &document.instances {
        let id = instance.id.as_str();
        if !valid_ascii_name(id, true) {
            return Err(SceneError::new(
                source,
                Some(id),
                "id экземпляра должен соответствовать [A-Za-z0-9_-]{1,64}",
            ));
        }
        if object_ids.contains_key(id) || !ids.insert(id) {
            return Err(SceneError::new(
                source,
                Some(id),
                "id экземпляра уже используется",
            ));
        }
        require_asset_path(source, id, assets, &instance.prefab, "префаб")?;
        require_extension(source, id, &instance.prefab, PREFAB_EXTENSION, "префаб")?;
        let mut targets = HashSet::with_capacity(instance.overrides.len());
        for change in &instance.overrides {
            crate::character::validate_fields(
                change.player_controller.as_deref(),
                change.npc_controller.as_deref(),
                change.vision,
                change.hearing,
            )
            .map_err(|message| SceneError::new(source, Some(id), message))?;
            if !valid_expanded_id(&change.target) {
                return Err(SceneError::new(
                    source,
                    Some(id),
                    format!("некорректный target override {:?}", change.target),
                ));
            }
            if !targets.insert(change.target.as_str()) {
                return Err(SceneError::new(
                    source,
                    Some(id),
                    format!("override для {:?} повторяется", change.target),
                ));
            }
            if let Some(mesh) = &change.mesh_renderer {
                if let Some(model) = &mesh.model {
                    require_asset_path(source, id, assets, model, "модель override")?;
                    require_model_extension(source, id, model, "модель override")?;
                }
                if let Some(texture) = &mesh.texture {
                    require_asset_path(source, id, assets, texture, "текстура override")?;
                    require_extension(source, id, texture, "png", "текстура override")?;
                }
                for material in mesh.materials.iter().flatten().flatten() {
                    require_asset_path(
                        source,
                        id,
                        assets,
                        material,
                        "материал части меша override",
                    )?;
                    require_extension(
                        source,
                        id,
                        material,
                        "rvemat",
                        "материал части меша override",
                    )?;
                }
                if let Some(material) = &mesh.material {
                    validate_material_override(source, id, assets, material)?;
                }
            }
            if let Some(settings) = change
                .camera
                .as_ref()
                .and_then(|camera| camera.settings.as_ref())
            {
                require_asset_path(source, id, assets, settings, "настройки камеры override")?;
                require_extension(
                    source,
                    id,
                    settings,
                    "camerasettings",
                    "настройки камеры override",
                )?;
            }
            if let Some(post_process) = change
                .camera
                .as_ref()
                .and_then(|camera| camera.post_process.as_ref())
            {
                require_asset_path(
                    source,
                    id,
                    assets,
                    post_process,
                    "постобработка камеры override",
                )?;
                require_extension(
                    source,
                    id,
                    post_process,
                    "postprocess",
                    "постобработка камеры override",
                )?;
            }
            if let Some(camera) = change.camera.as_ref() {
                validate_screen_shaders(source, id, assets, &camera.screen_shaders)?;
            }
            if let Some(material) = change
                .collider
                .as_ref()
                .and_then(|collider| collider.material.as_ref())
            {
                require_asset_path(source, id, assets, material, "физический материал override")?;
                require_extension(
                    source,
                    id,
                    material,
                    "rvephysmat",
                    "физический материал override",
                )?;
            }
            if let Some(problem) = change.joint.as_ref().and_then(joint_problem) {
                return Err(SceneError::new(source, Some(id), problem));
            }
            if let Some(problem) = change.spline.as_ref().and_then(spline_problem) {
                return Err(SceneError::new(source, Some(id), problem));
            }
            if let Some(mesh) = &change.spline_mesh {
                validate_spline_mesh(source, id, assets, mesh)?;
            }
            if let Some(trail) = &change.trail_renderer {
                validate_trail_renderer(source, id, assets, trail)?;
            }
            if let Some(projector) = &change.projector {
                validate_projector(source, id, assets, projector)?;
            }
            if let Some(environment) = &change.environment {
                validate_environment(source, id, assets, environment)?;
            }
            if let Some(audio) = &change.audio_source {
                validate_audio_source(source, id, assets, audio)?;
            }
            if let Some(zone) = &change.audio_zone {
                validate_audio_zone(source, id, assets, zone)?;
            }
            if let Some(shape) = &change.acoustic_shape {
                validate_acoustic_shape(source, id, assets, shape)?;
            }
            if let Some(probes) = &change.acoustic_probes {
                validate_acoustic_probes(source, id, probes)?;
            }
            if let Some(animator) = &change.animator {
                validate_animator_fields(source, id, assets, animator)?;
            }
            if let Some(emitter) = &change.particle_emitter {
                validate_particle_emitter(source, id, assets, emitter)?;
            }
            if let Some(fog) = &change.volumetric_fog {
                validate_volumetric_fog(source, id, fog)?;
            }
            if let Some(decal) = &change.decal {
                validate_decal(source, id, assets, decal)?;
            }
            if let Some(probe) = &change.reflection_probe {
                validate_reflection_probe(source, id, probe)?;
            }
            if let Some(transform) = &change.network_transform {
                validate_network_transform(source, id, transform)?;
            }
            if let Some(canvas) = &change.ui_canvas {
                validate_ui_canvas(source, id, assets, canvas)?;
            }
        }
    }
    Ok(())
}

/// Префаб, раскрытый в собственных локальных id.
struct LocalPrefab {
    objects: Vec<SceneObject>,
    assets: Vec<SceneAsset>,
    root: String,
    /// Объекты вложенных экземпляров → корень ближайшего из них, в локальных id.
    instance_roots: BTreeMap<String, String>,
}

struct Flat {
    objects: Vec<SceneObject>,
    assets: Vec<SceneAsset>,
    origins: BTreeMap<String, ObjectOrigin>,
    /// Объекты экземпляров → корень ближайшего объемлющего экземпляра.
    instance_roots: BTreeMap<String, String>,
}

struct Expander<'a, 'b> {
    load: &'a mut PrefabLoader<'b>,
    cache: HashMap<VirtualPath, Rc<LocalPrefab>>,
    stack: Vec<VirtualPath>,
    used: BTreeSet<VirtualPath>,
}

impl Expander<'_, '_> {
    /// Собственные объекты документа и раскрытые экземпляры в порядке объявления.
    fn flatten(
        &mut self,
        document: &SceneDocument,
        skip_overrides: Option<&str>,
    ) -> Result<Flat, SceneError> {
        let source = document.source_label();
        let mut objects = document.objects.clone();
        let mut assets = AssetMerge::new(&document.assets);
        let mut origins = BTreeMap::new();
        let mut instance_roots = BTreeMap::new();
        for instance in &document.instances {
            let prefab = self.prefab(&instance.prefab, source)?;
            assets.merge(&prefab.assets, source)?;
            let mut local = prefab.objects.clone();
            let local_ids = local
                .iter()
                .map(|object| object.id.clone())
                .collect::<HashSet<_>>();
            for object in &mut local {
                remap_object_refs(object, |reference| {
                    local_ids
                        .contains(reference)
                        .then(|| map_id(&instance.id, &prefab.root, reference))
                });
            }
            if skip_overrides != Some(instance.id.as_str()) {
                for change in &instance.overrides {
                    let object = local
                        .iter_mut()
                        .find(|object| object.id == change.target)
                        .ok_or_else(|| {
                            SceneError::new(
                                source,
                                Some(&instance.id),
                                format!(
                                    "override target {:?} не найден в префабе /{}",
                                    change.target,
                                    instance.prefab.as_str()
                                ),
                            )
                        })?;
                    apply_override(object, change)
                        .map_err(|message| SceneError::new(source, Some(&instance.id), message))?;
                }
            }
            for mut object in local {
                let target = object.id.clone();
                let is_root = target == prefab.root;
                object.id = map_id(&instance.id, &prefab.root, &target);
                if is_root {
                    object.parent = instance.parent.clone();
                    if let Some(name) = &instance.name {
                        object.name = (!name.is_empty()).then(|| name.clone());
                    }
                    if let Some(transform) = instance.transform {
                        object.transform = transform;
                    }
                } else {
                    object.parent = object
                        .parent
                        .as_deref()
                        .map(|parent| map_id(&instance.id, &prefab.root, parent));
                }
                if object.id.len() > MAX_EXPANDED_ID_BYTES {
                    return Err(SceneError::new(
                        source,
                        Some(&instance.id),
                        format!(
                            "раскрытый id {:?} длиннее {MAX_EXPANDED_ID_BYTES} байт",
                            object.id
                        ),
                    ));
                }
                let nearest = prefab.instance_roots.get(&target).map_or_else(
                    || instance.id.clone(),
                    |local| map_id(&instance.id, &prefab.root, local),
                );
                instance_roots.insert(object.id.clone(), nearest);
                origins.insert(
                    object.id.clone(),
                    ObjectOrigin {
                        instance: instance.id.clone(),
                        target,
                    },
                );
                objects.push(object);
            }
        }
        Ok(Flat {
            objects,
            assets: assets.finish(),
            origins,
            instance_roots,
        })
    }

    /// Раскрытый и полностью проверенный префаб; результат кэшируется по пути.
    fn prefab(&mut self, path: &VirtualPath, source: &str) -> Result<Rc<LocalPrefab>, SceneError> {
        if let Some(position) = self.stack.iter().position(|entry| entry == path) {
            let chain = self.stack[position..]
                .iter()
                .chain([path])
                .map(|path| format!("/{}", path.as_str()))
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(SceneError::new(
                source,
                None,
                format!("цикл префабов: {chain}"),
            ));
        }
        if let Some(prefab) = self.cache.get(path) {
            return Ok(Rc::clone(prefab));
        }
        if self.stack.len() >= MAX_PREFAB_DEPTH {
            return Err(SceneError::new(
                source,
                None,
                format!(
                    "вложенность префабов больше {MAX_PREFAB_DEPTH} на /{}",
                    path.as_str()
                ),
            ));
        }
        let document = (self.load)(path)?;
        if !document.is_prefab() {
            return Err(SceneError::new(
                document.source_label(),
                None,
                "документ загружен не как префаб",
            ));
        }
        self.used.insert(path.clone());
        self.stack.push(path.clone());
        let flat = self.flatten(&document, None);
        self.stack.pop();
        let flat = flat?;
        let flat_instance_roots = flat.instance_roots;
        let checked = SceneDocument {
            wind: None,
            navigation: None,
            assets: flat.assets,
            objects: flat.objects,
            instances: Vec::new(),
            source_label: document.source_label().to_owned(),
            kind: DocumentKind::Prefab,
            expanded: true,
            instance_roots: Default::default(),
        };
        checked.validate()?;
        let root = checked
            .objects
            .iter()
            .find(|object| object.parent.is_none())
            .map(|object| object.id.clone())
            .expect("проверенный префаб имеет один корень");
        let prefab = Rc::new(LocalPrefab {
            objects: checked.objects,
            assets: checked.assets,
            root,
            instance_roots: flat_instance_roots,
        });
        self.cache.insert(path.clone(), Rc::clone(&prefab));
        Ok(prefab)
    }
}

/// Переносит ссылки на объекты в параметрах скриптов, соединении и контроллерах.
pub(crate) fn remap_object_refs(
    object: &mut SceneObject,
    mut remap: impl FnMut(&str) -> Option<String>,
) {
    fn remap_params(
        params: &mut BTreeMap<String, crate::ParamValue>,
        remap: &mut impl FnMut(&str) -> Option<String>,
    ) {
        fn visit(value: &mut crate::ParamValue, remap: &mut impl FnMut(&str) -> Option<String>) {
            match value {
                crate::ParamValue::Object(id) if !id.is_empty() => {
                    if let Some(mapped) = remap(id) {
                        *id = mapped;
                    }
                }
                crate::ParamValue::Array(values) => {
                    for value in values {
                        visit(value, remap);
                    }
                }
                _ => {}
            }
        }
        for value in params.values_mut() {
            visit(value, remap);
        }
    }
    if let Some(player) = &mut object.player_controller {
        if let Some(mapped) = remap(&player.camera) {
            player.camera = mapped;
        }
        if let Some(model) = &mut player.profile.model
            && let Some(mapped) = remap(model)
        {
            *model = mapped;
        }
    }
    if let Some(npc) = &mut object.npc_controller
        && let Some(model) = &mut npc.profile.model
        && let Some(mapped) = remap(model)
    {
        *model = mapped;
    }
    if let Some(connected) = object
        .joint
        .as_mut()
        .and_then(|joint| joint.connected.as_mut())
        && let Some(mapped) = remap(connected)
    {
        *connected = mapped;
    }
    for script in &mut object.lite_scripts {
        remap_params(&mut script.params, &mut remap);
    }
    for script in &mut object.heavy_scripts {
        remap_params(&mut script.params, &mut remap);
    }
}

/// Id объекта префаба в документе экземпляра: корень — id экземпляра, остальные —
/// `<экземпляр>.<локальный id>`.
fn map_id(instance: &str, root: &str, local: &str) -> String {
    if local == root {
        instance.to_owned()
    } else {
        format!("{instance}.{local}")
    }
}

/// Объединение `[[assets]]` по пути. Явный архив документа с экземпляром побеждает;
/// разные явные архивы из разных префабов — ошибка. Записи вложенных префабов не несут
/// `max_instances`: лимит берётся только из записи самого документа.
struct AssetMerge {
    entries: Vec<SceneAsset>,
    /// Индекс записи и признак, что её архив задан самим документом.
    index: HashMap<VirtualPath, (usize, bool)>,
}

impl AssetMerge {
    fn new(own: &[SceneAsset]) -> Self {
        let index = own
            .iter()
            .enumerate()
            .map(|(position, asset)| (asset.path.clone(), (position, asset.archive.is_some())))
            .collect();
        Self {
            entries: own.to_vec(),
            index,
        }
    }

    fn merge(&mut self, assets: &[SceneAsset], source: &str) -> Result<(), SceneError> {
        for asset in assets {
            match self.index.get(&asset.path).copied() {
                None => {
                    self.index
                        .insert(asset.path.clone(), (self.entries.len(), false));
                    // Лимит экземпляров задаёт только запись самого документа, не вложенного префаба.
                    self.entries.push(SceneAsset {
                        max_instances: None,
                        ..asset.clone()
                    });
                }
                Some((position, own_archive)) => {
                    let existing = &mut self.entries[position];
                    existing.auto_character &= asset.auto_character;
                    if own_archive {
                        continue;
                    }
                    match (&existing.archive, &asset.archive) {
                        (Some(left), Some(right)) if left != right => {
                            return Err(SceneError::new(
                                source,
                                None,
                                format!(
                                    "ресурс /{} назначен префабами в разные архивы {left:?} и {right:?}",
                                    asset.path.as_str()
                                ),
                            ));
                        }
                        (None, Some(archive)) => existing.archive = Some(archive.clone()),
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    fn finish(self) -> Vec<SceneAsset> {
        self.entries
    }
}

#[cfg(test)]
mod tests;
