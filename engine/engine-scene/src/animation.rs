//! Компонент `animator` сцены и запросы управления аниматором. Модуль хранит только схему:
//! состояние проигрывания и загрузка клипов находятся в `engine-animation` и мосте runtime.

use crate::document::{SceneError, SceneObject, require_asset_path};
use crate::world::ObjectHandle;
use engine_files::VirtualPath;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::Path;

/// Наибольшее число точек одномерного blend tree; совпадает с `engine_animation::MAX_TREE_POINTS`.
pub const MAX_BLEND_TREE_POINTS: usize = 16;
/// Наибольшее число клипов одного движения motion matching.
pub const MAX_MATCHING_CLIPS: usize = 256;
/// Наибольшее число костей признаков одного движения motion matching.
pub const MAX_MATCHING_BONES: usize = 16;

/// Аниматор объекта с `mesh_renderer`: клипы из FBX и декларативные blend tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimatorComponent {
    /// Use the direct parent's final skinning pose without a playback controller.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inherit_pose: bool,
    /// Дополнительные FBX только с клипами; обязаны быть объявлены в `[[assets]]`.
    #[serde(default, with = "clip_paths", skip_serializing_if = "Vec::is_empty")]
    pub clips: Vec<VirtualPath>,
    /// Движение, которое запускается при старте, если `play_on_start` включён.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_motion: Option<String>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub play_on_start: bool,
    /// Значение по умолчанию для `play_animation`, если скрипт не задал `loop`.
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub looping: bool,
    #[serde(default = "default_speed", skip_serializing_if = "is_default_speed")]
    pub speed: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blend_trees: Vec<BlendTree>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matching: Vec<MotionMatching>,
    #[serde(
        default = "default_marker_min_weight",
        skip_serializing_if = "is_default_marker_min_weight"
    )]
    pub marker_min_weight: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub markers: Vec<AnimationMarker>,
}

impl AnimatorComponent {
    /// Аниматор с настройками по умолчанию; редактор использует его при добавлении компонента.
    pub fn new() -> Self {
        Self {
            inherit_pose: false,
            clips: Vec::new(),
            default_motion: None,
            play_on_start: true,
            looping: true,
            speed: 1.0,
            blend_trees: Vec::new(),
            matching: Vec::new(),
            marker_min_weight: 0.5,
            markers: Vec::new(),
        }
    }
}

impl Default for AnimatorComponent {
    fn default() -> Self {
        Self::new()
    }
}

/// Одномерный blend tree: значение параметра выбирает и смешивает клипы по порогам.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendTree {
    pub name: String,
    pub parameter: String,
    pub points: Vec<BlendTreePoint>,
}

/// Точка blend tree; `clip` — имя клипа: stack модели или stem файла из `clips`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlendTreePoint {
    pub clip: String,
    pub threshold: f32,
}

/// Движение motion matching: клип и время выбираются поиском по признакам кадров.
///
/// Признаки кадра — позиции и скорости костей `bones` в координатах модели и скорость клипа.
/// Цель (скорость и тег) задаёт скрипт через `set_animation_goal`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MotionMatching {
    pub name: String,
    /// Имена узлов скелета, например стоп.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub bones: Vec<String>,
    /// Период поиска в секундах.
    #[serde(
        default = "default_search_interval",
        skip_serializing_if = "is_default_search_interval"
    )]
    pub search_interval: f32,
    /// Полупериод затухания перехода в секундах; 0 — мгновенная смена.
    #[serde(
        default = "default_blend_time",
        skip_serializing_if = "is_default_blend_time"
    )]
    pub blend_time: f32,
    #[serde(default = "default_weight", skip_serializing_if = "is_default_weight")]
    pub pose_weight: f32,
    #[serde(default = "default_weight", skip_serializing_if = "is_default_weight")]
    pub velocity_weight: f32,
    #[serde(default = "default_weight", skip_serializing_if = "is_default_weight")]
    pub trajectory_weight: f32,
    pub clips: Vec<MatchingClip>,
}

impl MotionMatching {
    /// Движение с настройками по умолчанию; редактор использует его при добавлении.
    pub fn new(name: String) -> Self {
        Self {
            name,
            bones: Vec::new(),
            search_interval: default_search_interval(),
            blend_time: default_blend_time(),
            pose_weight: 1.0,
            velocity_weight: 1.0,
            trajectory_weight: 1.0,
            clips: Vec::new(),
        }
    }
}

/// Клип базы motion matching.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchingClip {
    /// Имя клипа: stack модели или stem файла из `clips`.
    pub clip: String,
    /// Скорость персонажа в клипе в координатах модели, м/с.
    #[serde(default, skip_serializing_if = "is_zero_vector")]
    pub velocity: [f32; 3],
    /// Тег записи; цель с тегом ищет только среди записей с тем же тегом.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tag: String,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    pub looping: bool,
}

/// Кадр движения motion matching, который мост отдаёт скриптам после продвижения.
#[derive(Clone, Debug, PartialEq)]
pub struct AnimationMatch {
    pub motion: String,
    pub clip: String,
    /// Время в клипе, секунды.
    pub time: f32,
}

/// Именованный маркер клипа в секундах от начала клипа.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnimationMarker {
    pub clip: String,
    pub name: String,
    pub time: f32,
}

/// Запрос к аниматору, накопленный скриптами за кадр.
#[derive(Clone, Debug, PartialEq)]
pub enum AnimationRequest {
    /// `obj:play_animation(motion, options)`.
    Play {
        object: ObjectHandle,
        motion: String,
        fade: f32,
        looping: Option<bool>,
        then: Option<String>,
    },
    /// `obj:set_animation_weight(motion, weight, fade)`.
    SetWeight {
        object: ObjectHandle,
        motion: String,
        weight: f32,
        fade: f32,
    },
    /// `obj:set_animation_parameter(name, value)`.
    SetParameter {
        object: ObjectHandle,
        name: String,
        value: f32,
    },
    /// Цель стопы в координатах модели, поворот вокруг Y в радианах.
    FootIk {
        object: ObjectHandle,
        name: String,
        target: [f32; 3],
        yaw: f32,
        weight: f32,
    },
    /// Вектор поворота в радианах в координатах модели.
    BoneOffset {
        object: ObjectHandle,
        name: String,
        offset: [f32; 3],
    },
    /// Вектор поворота в радианах в осях родителя, до локального вращения кости.
    LocalBoneOffset {
        object: ObjectHandle,
        name: String,
        offset: [f32; 3],
    },
    /// `obj:set_animation_goal(velocity, tag)`: цель motion matching в координатах модели.
    MatchGoal {
        object: ObjectHandle,
        velocity: [f32; 3],
        tag: String,
    },
    /// Темп motion matching от контроллера персонажа. Не ускоряет отдельные жесты.
    SetMatchingSpeed { object: ObjectHandle, speed: f32 },
    /// `obj:set_animation_speed(speed)`.
    SetSpeed { object: ObjectHandle, speed: f32 },
    /// `obj:stop_animation()`: мгновенная остановка всех движений.
    Stop { object: ObjectHandle },
}

/// Проверяет аниматор объекта: зависимости объекта и поля компонента.
pub(crate) fn validate_animator(
    source: &str,
    object: &SceneObject,
    asset_paths: &HashSet<VirtualPath>,
    animator: &AnimatorComponent,
) -> Result<(), SceneError> {
    let id = object.id.as_str();
    if object.mesh_renderer.is_none() {
        return Err(SceneError::new(
            source,
            Some(id),
            "animator требует mesh_renderer",
        ));
    }
    validate_animator_fields(source, id, asset_paths, animator)
}

pub(crate) fn validate_pose_parent(
    source: &str,
    id: &str,
    animator: Option<&AnimatorComponent>,
    parent: Option<&AnimatorComponent>,
) -> Result<(), SceneError> {
    if animator.is_some_and(|a| a.inherit_pose) && parent.is_none_or(|a| a.inherit_pose) {
        return Err(SceneError::new(
            source,
            Some(id),
            "animator.inherit_pose requires a direct parent with a non-inheriting animator",
        ));
    }
    Ok(())
}

/// Проверяет поля компонента: скорость, клипы, имена и blend tree.
///
/// Используется и для override префаба, который заменяет компонент целиком.
pub(crate) fn validate_animator_fields(
    source: &str,
    id: &str,
    asset_paths: &HashSet<VirtualPath>,
    animator: &AnimatorComponent,
) -> Result<(), SceneError> {
    let error = |message: String| SceneError::new(source, Some(id), message);
    if animator.inherit_pose {
        let inherited = AnimatorComponent {
            inherit_pose: true,
            ..Default::default()
        };
        if *animator != inherited {
            return Err(error(
                "animator.inherit_pose cannot be combined with clips, markers or playback settings"
                    .into(),
            ));
        }
        return Ok(());
    }
    if !animator.speed.is_finite() || animator.speed < 0.0 {
        return Err(error(
            "animator.speed должен быть конечным и не меньше 0".to_owned(),
        ));
    }
    if !animator.marker_min_weight.is_finite() || !(0.0..=1.0).contains(&animator.marker_min_weight)
    {
        return Err(error(
            "animator.marker_min_weight должен быть конечным и лежать в [0, 1]".to_owned(),
        ));
    }
    let mut clip_names = HashSet::new();
    for clip in &animator.clips {
        require_asset_path(source, id, asset_paths, clip, "клип")?;
        require_clip_extension(source, id, clip)?;
        let stem = clip_stem(clip);
        if !clip_names.insert(stem.to_ascii_lowercase()) {
            return Err(error(format!(
                "имя клипа `{stem}` повторяется без учёта регистра"
            )));
        }
    }
    if animator.default_motion.as_deref() == Some("") {
        return Err(error(
            "animator.default_motion не может быть пустым".to_owned(),
        ));
    }
    let mut tree_names = HashSet::new();
    for matching in &animator.matching {
        validate_matching(&error, &clip_names, matching)?;
        if !tree_names.insert(matching.name.clone()) {
            return Err(error(format!(
                "движение motion matching `{}` повторяется",
                matching.name
            )));
        }
    }
    for tree in &animator.blend_trees {
        if !is_identifier(&tree.name) {
            return Err(error(format!(
                "имя blend tree `{}` должно быть идентификатором",
                tree.name
            )));
        }
        if !tree_names.insert(tree.name.clone()) {
            return Err(error(format!(
                "blend tree `{}` повторяется или совпадает с motion matching",
                tree.name
            )));
        }
        if clip_names.contains(&tree.name.to_ascii_lowercase()) {
            return Err(error(format!(
                "имя blend tree `{}` совпадает с именем клипа",
                tree.name
            )));
        }
        if !is_identifier(&tree.parameter) {
            return Err(error(format!(
                "параметр blend tree `{}` должен быть идентификатором",
                tree.name
            )));
        }
        if tree.points.is_empty() || tree.points.len() > MAX_BLEND_TREE_POINTS {
            return Err(error(format!(
                "blend tree `{}` должен содержать от 1 до {MAX_BLEND_TREE_POINTS} точек",
                tree.name
            )));
        }
        for point in &tree.points {
            if point.clip.is_empty() {
                return Err(error(format!(
                    "точка blend tree `{}` должна ссылаться на клип",
                    tree.name
                )));
            }
            if !point.threshold.is_finite() {
                return Err(error(format!(
                    "порог точки blend tree `{}` должен быть конечным",
                    tree.name
                )));
            }
        }
        if !tree
            .points
            .windows(2)
            .all(|pair| pair[0].threshold < pair[1].threshold)
        {
            return Err(error(format!(
                "пороги blend tree `{}` должны строго возрастать",
                tree.name
            )));
        }
    }
    let mut marker_keys = HashSet::new();
    for marker in &animator.markers {
        if marker.clip.is_empty() {
            return Err(error(
                "animator marker.clip не может быть пустым".to_owned(),
            ));
        }
        if !is_identifier(&marker.name) {
            return Err(error(format!(
                "имя маркера `{}` должно быть идентификатором",
                marker.name
            )));
        }
        if !marker.time.is_finite() || marker.time < 0.0 {
            return Err(error(format!(
                "время маркера `{}` должно быть конечным и не меньше 0",
                marker.name
            )));
        }
        let time_bits = if marker.time == 0.0 {
            0
        } else {
            marker.time.to_bits()
        };
        if !marker_keys.insert((marker.clip.as_str(), marker.name.as_str(), time_bits)) {
            return Err(error(format!(
                "маркер `{}` для клипа `{}` с временем {} повторяется",
                marker.name, marker.clip, marker.time
            )));
        }
    }
    Ok(())
}

fn validate_matching(
    error: &impl Fn(String) -> SceneError,
    clip_names: &HashSet<String>,
    matching: &MotionMatching,
) -> Result<(), SceneError> {
    let name = &matching.name;
    if !is_identifier(name) {
        return Err(error(format!(
            "имя motion matching `{name}` должно быть идентификатором"
        )));
    }
    if clip_names.contains(&name.to_ascii_lowercase()) {
        return Err(error(format!(
            "имя motion matching `{name}` совпадает с именем клипа"
        )));
    }
    if matching.clips.is_empty() || matching.clips.len() > MAX_MATCHING_CLIPS {
        return Err(error(format!(
            "motion matching `{name}` должен содержать от 1 до {MAX_MATCHING_CLIPS} клипов"
        )));
    }
    if matching.bones.len() > MAX_MATCHING_BONES || matching.bones.iter().any(String::is_empty) {
        return Err(error(format!(
            "motion matching `{name}`: до {MAX_MATCHING_BONES} непустых имён костей"
        )));
    }
    if !(matching.search_interval.is_finite() && matching.search_interval > 0.0) {
        return Err(error(format!(
            "motion matching `{name}`: search_interval должен быть конечным и больше 0"
        )));
    }
    let non_negative = |value: f32| value.is_finite() && value >= 0.0;
    if !non_negative(matching.blend_time)
        || !non_negative(matching.pose_weight)
        || !non_negative(matching.velocity_weight)
        || !non_negative(matching.trajectory_weight)
    {
        return Err(error(format!(
            "motion matching `{name}`: blend_time и веса должны быть конечными и не меньше 0"
        )));
    }
    for clip in &matching.clips {
        if clip.clip.is_empty() {
            return Err(error(format!(
                "клип motion matching `{name}` должен ссылаться на клип"
            )));
        }
        if !clip.velocity.iter().all(|value| value.is_finite()) {
            return Err(error(format!(
                "motion matching `{name}`: скорость клипа `{}` должна быть конечной",
                clip.clip
            )));
        }
        if !clip.tag.is_empty() && !is_identifier(&clip.tag) {
            return Err(error(format!(
                "motion matching `{name}`: тег `{}` должен быть идентификатором",
                clip.tag
            )));
        }
    }
    Ok(())
}

/// Stem файла клипа, например `run` для `/anims/run.fbx`.
pub fn clip_stem(clip: &VirtualPath) -> &str {
    Path::new(clip.as_str())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
}

/// Клип читается из FBX или glTF; дерево анимаций не содержит.
fn require_clip_extension(
    source: &str,
    object_id: &str,
    clip: &VirtualPath,
) -> Result<(), SceneError> {
    let supported = Path::new(clip.as_str())
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            ["fbx", "gltf", "glb"]
                .iter()
                .any(|supported| extension.eq_ignore_ascii_case(supported))
        });
    if supported {
        return Ok(());
    }
    Err(SceneError::new(
        source,
        Some(object_id),
        format!(
            "клип анимации /{} должен иметь расширение .fbx, .gltf или .glb",
            clip.as_str()
        ),
    ))
}

fn is_identifier(value: &str) -> bool {
    let mut chars = value.chars();
    matches!(chars.next(), Some(first) if first == '_' || first.is_ascii_alphabetic())
        && chars.all(|character| character == '_' || character.is_ascii_alphanumeric())
}

fn default_true() -> bool {
    true
}

fn is_true(value: &bool) -> bool {
    *value
}

fn default_speed() -> f32 {
    1.0
}

fn is_default_speed(value: &f32) -> bool {
    *value == 1.0
}

fn default_search_interval() -> f32 {
    0.1
}

fn is_default_search_interval(value: &f32) -> bool {
    *value == default_search_interval()
}

fn default_blend_time() -> f32 {
    0.1
}

fn is_default_blend_time(value: &f32) -> bool {
    *value == default_blend_time()
}

fn default_weight() -> f32 {
    1.0
}

fn is_default_weight(value: &f32) -> bool {
    *value == default_weight()
}

fn is_zero_vector(value: &[f32; 3]) -> bool {
    *value == [0.0; 3]
}

fn default_marker_min_weight() -> f32 {
    0.5
}

fn is_default_marker_min_weight(value: &f32) -> bool {
    *value == default_marker_min_weight()
}

/// Список виртуальных путей в TOML: строки с ведущим `/`.
mod clip_paths {
    use engine_files::VirtualPath;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S>(value: &[VirtualPath], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.collect_seq(value.iter().map(|path| format!("/{}", path.as_str())))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Vec<VirtualPath>, D::Error>
    where
        D: Deserializer<'de>,
    {
        let values = Vec::<String>::deserialize(deserializer)?;
        values
            .into_iter()
            .map(|value| {
                VirtualPath::parse(&value)
                    .map_err(|_| D::Error::custom(format!("некорректный virtual path {value}")))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::{AnimatorComponent, SceneDocument, World};

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
    const ASSETS: &str = "[[assets]]\npath = \"/models/hero.fbx\"\n[[assets]]\npath = \"/anims/run.fbx\"\n[[assets]]\npath = \"/anims/walk.fbx\"\n[[assets]]\npath = \"/other/Run.fbx\"\n[[assets]]\npath = \"/anims/idle.png\"\n";

    fn parse(input: &str) -> Result<SceneDocument, crate::SceneError> {
        SceneDocument::parse("scenes/test.rvescene", input)
    }

    fn source(animator: &str) -> String {
        format!(
            "{ASSETS}{CAMERA}[[objects]]\nid = \"hero\"\n[objects.mesh_renderer]\nmodel = \"/models/hero.fbx\"\n[objects.animator]\n{animator}\n"
        )
    }

    fn error_for(animator: &str) -> String {
        parse(&source(animator)).unwrap_err().to_string()
    }

    #[test]
    fn defaults_apply_and_default_fields_are_not_serialized() {
        let document = parse(&source("")).unwrap();
        let animator = document.objects[1].animator.clone().unwrap();
        assert_eq!(animator, AnimatorComponent::new());
        assert!(animator.play_on_start && animator.looping);
        assert_eq!(animator.speed, 1.0);
        assert_eq!(animator.marker_min_weight, 0.5);
        assert!(animator.markers.is_empty());
        let text = document.to_toml().unwrap();
        assert!(text.contains("[objects.animator]"), "{text}");
        for field in [
            "inherit_pose",
            "play_on_start",
            "looping",
            "speed",
            "clips",
            "blend_trees",
            "matching",
            "marker_min_weight",
            "markers",
        ] {
            assert!(
                !text.contains(field),
                "{field} не должен сохраняться: {text}"
            );
        }
    }

    #[test]
    fn inherited_pose_requires_a_direct_playback_parent_and_no_own_motions() {
        let child = r#"
[[objects]]
id = "coat"
parent = "hero"
[objects.mesh_renderer]
model = "/models/hero.fbx"
[objects.animator]
inherit_pose = true
"#;
        let scene = format!("{}{child}", source(""));
        let saved = parse(&scene).unwrap().to_toml().unwrap();
        assert!(
            parse(&saved).unwrap().objects[2]
                .animator
                .as_ref()
                .unwrap()
                .inherit_pose
        );
        let nested = child
            .replace("parent = \"hero\"", "parent = \"coat\"")
            .replace("id = \"coat\"", "id = \"hat\"");
        for invalid in [
            source("inherit_pose = true"),
            scene.replace("parent = \"hero\"", "parent = \"camera\""),
            format!("{scene}{nested}"),
            format!("{scene}clips = [\"/anims/run.fbx\"]"),
            format!("{scene}default_motion = \"Walk\""),
            format!("{scene}markers = [{{clip='Walk', name='step', time=0.1}}]"),
        ] {
            assert!(
                parse(&invalid)
                    .unwrap_err()
                    .to_string()
                    .contains("inherit_pose")
            );
        }
    }

    #[test]
    fn full_component_round_trips_through_toml() {
        let fields = "clips = [\"/anims/run.fbx\", \"/anims/walk.fbx\"]\ndefault_motion = \"locomotion\"\nplay_on_start = false\nlooping = false\nspeed = 0.5\nmarker_min_weight = 0.75\n\n[[objects.animator.blend_trees]]\nname = \"locomotion\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"walk\"\nthreshold = 1.0\n\n[[objects.animator.blend_trees.points]]\nclip = \"run\"\nthreshold = 4.0\n\n[[objects.animator.markers]]\nclip = \"walk\"\nname = \"FootDown\"\ntime = 0.0\n\n[[objects.animator.markers]]\nclip = \"walk\"\nname = \"FootDown\"\ntime = 0.5\n";
        let document = parse(&source(fields)).unwrap();
        let animator = document.objects[1].animator.clone().unwrap();
        assert_eq!(animator.clips.len(), 2);
        assert_eq!(animator.default_motion.as_deref(), Some("locomotion"));
        assert!(!animator.play_on_start && !animator.looping);
        assert_eq!(animator.speed, 0.5);
        assert_eq!(animator.marker_min_weight, 0.75);
        assert_eq!(animator.markers.len(), 2);
        assert_eq!(animator.markers[0].name, "FootDown");
        assert_eq!(animator.markers[0].time, 0.0);
        assert_eq!(animator.blend_trees[0].points[1].clip, "run");

        let text = document.to_toml().unwrap();
        assert!(text.contains("/anims/run.fbx"), "{text}");
        let again = parse(&text).unwrap();
        assert_eq!(again.objects[1].animator, document.objects[1].animator);
    }

    #[test]
    fn scenes_without_animator_do_not_serialize_the_field() {
        let text = format!("{ASSETS}{CAMERA}");
        let document = parse(&text).unwrap();
        assert!(!document.to_toml().unwrap().contains("animator"));
    }

    #[test]
    fn validation_reports_each_broken_rule() {
        let cases = [
            ("clips = [\"/anims/missing.fbx\"]", "[[assets]]", "missing"),
            ("clips = [\"/anims/idle.png\"]", ".fbx", "png"),
            (
                "clips = [\"/anims/run.fbx\", \"/other/Run.fbx\"]",
                "без учёта регистра",
                "dup",
            ),
            ("speed = -1.0", "speed", "neg"),
            ("speed = nan", "speed", "nan speed"),
            (
                "marker_min_weight = -0.1",
                "marker_min_weight",
                "negative marker weight",
            ),
            (
                "marker_min_weight = 1.1",
                "marker_min_weight",
                "large marker weight",
            ),
            (
                "marker_min_weight = nan",
                "marker_min_weight",
                "nan marker weight",
            ),
            (
                "[[objects.animator.markers]]\nclip = \"\"\nname = \"Hit\"\ntime = 0.0\n",
                "clip не может быть пустым",
                "empty marker clip",
            ),
            (
                "[[objects.animator.markers]]\nclip = \"walk\"\nname = \"bad-name\"\ntime = 0.0\n",
                "идентификатор",
                "invalid marker name",
            ),
            (
                "[[objects.animator.markers]]\nclip = \"walk\"\nname = \"Hit\"\ntime = -0.1\n",
                "время маркера",
                "negative marker time",
            ),
            (
                "[[objects.animator.markers]]\nclip = \"walk\"\nname = \"Hit\"\ntime = nan\n",
                "время маркера",
                "non-finite marker time",
            ),
            (
                "[[objects.animator.markers]]\nclip = \"walk\"\nname = \"Hit\"\ntime = 0.5\n\n[[objects.animator.markers]]\nclip = \"walk\"\nname = \"Hit\"\ntime = 0.5\n",
                "повторяется",
                "duplicate marker",
            ),
            ("default_motion = \"\"", "default_motion", "empty default"),
            (
                "clips = [\"/anims/run.fbx\"]\n\n[[objects.animator.blend_trees]]\nname = \"run\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"run\"\nthreshold = 1.0\n",
                "совпадает с именем клипа",
                "tree name clip",
            ),
            (
                "\n[[objects.animator.blend_trees]]\nname = \"1walk\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"a\"\nthreshold = 1.0\n",
                "идентификатор",
                "tree identifier",
            ),
            (
                "\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"a\"\nthreshold = 1.0\n\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"a\"\nthreshold = 1.0\n",
                "повторяется",
                "tree duplicate",
            ),
            (
                "\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\npoints = []\n",
                "от 1 до 16",
                "tree empty",
            ),
            (
                "\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"a\"\nthreshold = 2.0\n\n[[objects.animator.blend_trees.points]]\nclip = \"b\"\nthreshold = 2.0\n",
                "строго возрастать",
                "tree thresholds",
            ),
            (
                "\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"\"\nthreshold = 1.0\n",
                "ссылаться на клип",
                "tree empty clip",
            ),
            ("pitch = 2.0", "pitch", "unknown field"),
        ];
        for (fields, expected, label) in cases {
            let message = error_for(fields);
            assert!(message.contains(expected), "{label}: {message}");
        }
    }

    const MATCHING: &str = "\n[[objects.animator.matching]]\nname = \"loco\"\nbones = [\"Foot.L\", \"Foot.R\"]\nsearch_interval = 0.2\nblend_time = 0.0\ntrajectory_weight = 2.0\n\n[[objects.animator.matching.clips]]\nclip = \"walk\"\nvelocity = [0.0, 0.0, 1.5]\ntag = \"stand\"\n\n[[objects.animator.matching.clips]]\nclip = \"fall\"\nlooping = false\n";

    #[test]
    fn motion_matching_round_trips_and_keeps_defaults_out_of_the_file() {
        let document = parse(&source(MATCHING)).unwrap();
        let animator = document.objects[1].animator.clone().unwrap();
        let matching = &animator.matching[0];
        assert_eq!(matching.name, "loco");
        assert_eq!(matching.bones, ["Foot.L", "Foot.R"]);
        assert_eq!((matching.search_interval, matching.blend_time), (0.2, 0.0));
        assert_eq!(
            (
                matching.pose_weight,
                matching.velocity_weight,
                matching.trajectory_weight
            ),
            (1.0, 1.0, 2.0)
        );
        assert_eq!(matching.clips[0].velocity, [0.0, 0.0, 1.5]);
        assert_eq!(matching.clips[0].tag, "stand");
        assert!(matching.clips[0].looping && !matching.clips[1].looping);
        assert_eq!(matching.clips[1].velocity, [0.0; 3]);
        assert!(matching.clips[1].tag.is_empty());

        let text = document.to_toml().unwrap();
        for field in ["pose_weight", "velocity_weight", "looping = true"] {
            assert!(!text.contains(field), "{field}: {text}");
        }
        let again = parse(&text).unwrap();
        assert_eq!(again.objects[1].animator, document.objects[1].animator);

        let defaults = crate::MotionMatching::new("loco".to_owned());
        assert_eq!((defaults.search_interval, defaults.blend_time), (0.1, 0.1));
    }

    #[test]
    fn motion_matching_validation_reports_each_broken_rule() {
        let matching = |fields: &str, clip: &str| {
            format!(
                "\n[[objects.animator.matching]]\nname = \"loco\"\n{fields}\n\n[[objects.animator.matching.clips]]\n{clip}\n"
            )
        };
        let cases = [
            (
                matching("", "clip = \"\""),
                "ссылаться на клип",
                "empty clip",
            ),
            (
                matching("", "clip = \"walk\"\nvelocity = [0.0, nan, 0.0]"),
                "конечной",
                "velocity",
            ),
            (
                matching("", "clip = \"walk\"\ntag = \"on-ground\""),
                "тег",
                "tag",
            ),
            (
                matching("search_interval = 0.0", "clip = \"walk\""),
                "search_interval",
                "interval",
            ),
            (
                matching("blend_time = -1.0", "clip = \"walk\""),
                "blend_time",
                "blend",
            ),
            (
                matching("pose_weight = nan", "clip = \"walk\""),
                "веса",
                "weight",
            ),
            (
                matching("bones = [\"\"]", "clip = \"walk\""),
                "имён костей",
                "bone",
            ),
            (
                "\n[[objects.animator.matching]]\nname = \"loco\"\nclips = []\n".to_owned(),
                "от 1 до 256",
                "no clips",
            ),
            (
                matching("", "clip = \"walk\"").replace("\"loco\"", "\"1loco\""),
                "идентификатором",
                "name",
            ),
            (
                format!(
                    "clips = [\"/anims/run.fbx\"]\n{}",
                    matching("", "clip = \"run\"").replace("\"loco\"", "\"run\"")
                ),
                "совпадает с именем клипа",
                "clip name",
            ),
            (
                format!(
                    "{}{}",
                    matching("", "clip = \"walk\""),
                    matching("", "clip = \"run\"")
                ),
                "повторяется",
                "duplicate",
            ),
            (
                format!(
                    "{}\n[[objects.animator.blend_trees]]\nname = \"loco\"\nparameter = \"speed\"\n\n[[objects.animator.blend_trees.points]]\nclip = \"a\"\nthreshold = 1.0\n",
                    matching("", "clip = \"walk\"")
                ),
                "совпадает с motion matching",
                "tree name",
            ),
            (
                matching("", "clip = \"walk\"\nspeed = 1.0"),
                "speed",
                "unknown field",
            ),
        ];
        for (fields, expected, label) in cases {
            let message = error_for(&fields);
            assert!(message.contains(expected), "{label}: {message}");
        }
    }

    #[test]
    fn clips_accept_every_animated_model_format() {
        let assets =
            "[[assets]]\npath = \"/anims/walk.GLTF\"\n[[assets]]\npath = \"/anims/wave.glb\"\n";
        let clips = "clips = [\"/anims/run.fbx\", \"/anims/walk.GLTF\", \"/anims/wave.glb\"]";
        let document = parse(&format!("{assets}{}", source(clips))).unwrap();
        let clips = &document.objects[1].animator.as_ref().unwrap().clips;
        assert_eq!(clips.len(), 3);

        let message = error_for("clips = [\"/anims/idle.png\"]");
        assert!(message.contains(".gltf"), "{message}");
    }

    #[test]
    fn clip_stems_must_be_unique_ignoring_case() {
        let message = error_for("clips = [\"/anims/run.fbx\", \"/other/Run.fbx\"]");
        assert!(message.contains("`Run`"), "{message}");
    }

    #[test]
    fn static_object_cannot_have_an_animator() {
        let message =
            parse(&source("").replace("id = \"hero\"\n", "id = \"hero\"\nstatic = true\n"))
                .unwrap_err()
                .to_string();
        assert!(
            message.contains("статический объект не может иметь animator"),
            "{message}"
        );
    }

    #[test]
    fn animator_needs_mesh_renderer_and_accepts_lod_group() {
        let without_mesh =
            format!("{ASSETS}{CAMERA}[[objects]]\nid = \"hero\"\n[objects.animator]\n");
        let message = parse(&without_mesh).unwrap_err().to_string();
        assert!(message.contains("mesh_renderer"), "{message}");

        let with_lod = format!(
            "{}[objects.lod_group]\n[[objects.lod_group.levels]]\nmodel = \"/models/hero.fbx\"\ndistance = 10.0\n",
            source("")
        );
        let document = parse(&with_lod).unwrap();
        let hero = document
            .objects
            .iter()
            .find(|object| object.id == "hero")
            .unwrap();
        assert!(hero.animator.is_some() && hero.lod_group.is_some());
    }

    #[test]
    fn world_exposes_the_animator_of_its_object() {
        let document = parse(&source("clips = [\"/anims/run.fbx\"]")).unwrap();
        let world = World::from_document(&document).unwrap();
        let hero = world.handle("hero").unwrap();
        let animator = world.animator(hero).unwrap();
        assert_eq!(animator.clips[0].as_str(), "anims/run.fbx");
        assert!(world.animator(world.handle("camera").unwrap()).is_none());
    }
}
