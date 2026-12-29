//! Роли персонажей и независимые датчики. Все расстояния в метрах, время в секундах.

use serde::{Deserialize, Serialize};

/// По одной паре [скорость в м/с, длина шага в м] на каждый режим движения.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DirectionalGait {
    pub walk: [f32; 2],
    pub run: [f32; 2],
    pub crouch: [f32; 2],
}

/// Скорости по горизонтали, ускорение и торможение в м/с². Длина шага — от одной
/// постановки стопы до следующей постановки противоположной стопы.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LocomotionSettings {
    pub walk_speed: f32,
    pub run_speed: f32,
    pub crouch_speed: f32,
    pub acceleration: f32,
    pub braking: f32,
    pub turn_speed_deg: f32,
    /// Доля цилиндрической части капсулы, остающаяся при полном приседе.
    pub crouch_height_ratio: f32,
    pub crouch_time: f32,
    pub jump_windup: f32,
    pub jump_speed: f32,
    pub gravity: f32,
    pub terminal_speed: f32,
    pub heavy_landing_speed: f32,
    pub walk_step_length: f32,
    pub run_step_length: f32,
    pub crouch_step_length: f32,
    /// При отсутствии отдельных замеров используются продольные значения.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagonal: Option<DirectionalGait>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sideways: Option<DirectionalGait>,
}

impl Default for LocomotionSettings {
    fn default() -> Self {
        Self {
            walk_speed: 2.325,
            run_speed: 4.83,
            crouch_speed: 0.83,
            acceleration: 28.0,
            braking: 36.0,
            turn_speed_deg: 620.0,
            crouch_height_ratio: 0.50 / 0.84,
            crouch_time: 0.35,
            jump_windup: 0.105,
            jump_speed: 4.35,
            gravity: 12.5,
            terminal_speed: 9.0,
            heavy_landing_speed: 6.0,
            walk_step_length: 1.05,
            run_step_length: 1.65,
            crouch_step_length: 0.55,
            diagonal: None,
            sideways: None,
        }
    }
}

/// Размеры ноги в метрах в позе стоя. Нужны ригам с отличными от эталона пропорциями.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LegDimensions {
    pub hip_height: f32,
    pub ankle_height: f32,
    /// Сумма длин бедра и голени по костям, без стопы.
    pub length: f32,
}

/// Инерция дополнительной кости поверх авторских ключей в осях модели.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BoneSpring {
    pub bone: String,
    pub frequency_hz: f32,
    pub gain: f32,
    pub limit_deg: f32,
}

/// Один скелет тела, лица и одежды. Суффиксы пар в порядке слева направо.
/// Необязательные процедурные каналы допускают отсутствие кости в модели.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CharacterProfile {
    /// Id дочернего объекта с mesh_renderer и animator. None для невидимой капсулы.
    pub model: Option<String>,
    /// Поворот модели относительно направления движения персонажа (вперёд по -Z).
    pub yaw_offset_deg: f32,
    /// Рост рига в метрах при единичном масштабе модели и корня. Масштабирует
    /// IK для сходных пропорций. Капсула, камера и длина шага задаются отдельно.
    pub rig_height: f32,
    /// Движение motion matching с тегами stand, crouch, air. Секундные циклы
    /// walk/run/crouch с суффиксом направления (_f, _fr, _r, _br, _b, _bl, _l, _fl)
    /// дают фазу шага по времени клипа. Остальные используют фазу локомоции.
    pub motion: String,
    /// Отдельное движение для упора рукой в стену. Пустая строка оставляет только IK.
    pub brace: String,
    pub pelvis: String,
    pub spine: String,
    pub head: String,
    pub blink: [String; 2],
    pub gaze: [String; 2],
    pub brow: [String; 2],
    pub smile: [String; 2],
    pub jaw: String,
    pub feet: [String; 2],
    pub hands: [String; 2],
    pub palms: [String; 2],
    pub hair: [String; 2],
    pub hem: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leg: Option<LegDimensions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub springs: Vec<BoneSpring>,
}

impl CharacterProfile {
    /// Рост Мики, по которой рассчитаны размеры и досягаемость конечностей.
    pub const DEFAULT_RIG_HEIGHT: f32 = 1.713;
}

impl Default for CharacterProfile {
    fn default() -> Self {
        Self {
            model: None,
            yaw_offset_deg: 180.0,
            rig_height: Self::DEFAULT_RIG_HEIGHT,
            motion: "locomotion".into(),
            brace: "brace".into(),
            pelvis: "Pelvis".into(),
            spine: "Spine".into(),
            head: "Head".into(),
            blink: ["Blink.L".into(), "Blink.R".into()],
            gaze: ["Gaze.L".into(), "Gaze.R".into()],
            brow: ["Brow.L".into(), "Brow.R".into()],
            smile: ["Smile.L".into(), "Smile.R".into()],
            jaw: "Jaw".into(),
            feet: ["Foot.L".into(), "Foot.R".into()],
            hands: ["Hand.L".into(), "Hand.R".into()],
            palms: ["Palm.L".into(), "Palm.R".into()],
            hair: ["Locks".into(), "Ends".into()],
            hem: "Breeze".into(),
            leg: None,
            springs: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayerCameraMode {
    #[default]
    FirstPerson,
    ThirdPerson,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayerControllerComponent {
    /// Id дочерней камеры. Активность задаёт CameraComponent.
    pub camera: String,
    pub mode: PlayerCameraMode,
    pub sensitivity: f32,
    /// Наклон при создании контроллера. Отрицательный угол направляет камеру вниз.
    pub initial_pitch_deg: f32,
    /// Смещения от стоп стоящего персонажа при yaw = 0, вперёд по -Z.
    pub first_person_offset: [f32; 3],
    pub third_person_offset: [f32; 3],
    pub third_person_distance: f32,
    pub camera_radius: f32,
    pub camera_return_speed: f32,
    pub locomotion: LocomotionSettings,
    pub profile: CharacterProfile,
}

impl PlayerControllerComponent {
    pub const PITCH_LIMITS: std::ops::RangeInclusive<f32> = -89.0..=80.0;
}

impl Default for PlayerControllerComponent {
    fn default() -> Self {
        Self {
            camera: "camera".into(),
            mode: PlayerCameraMode::FirstPerson,
            sensitivity: 0.115,
            initial_pitch_deg: 7.0,
            first_person_offset: [0.0, 1.52, -0.135],
            third_person_offset: [0.0, 1.01, 0.0],
            third_person_distance: 2.45,
            camera_radius: 0.265,
            camera_return_speed: 9.0,
            locomotion: LocomotionSettings::default(),
            profile: CharacterProfile::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NpcControllerComponent {
    pub arrival_radius: f32,
    pub repath_interval: f32,
    pub locomotion: LocomotionSettings,
    pub profile: CharacterProfile,
}

impl Default for NpcControllerComponent {
    fn default() -> Self {
        Self {
            arrival_radius: 0.2,
            repath_interval: 0.25,
            locomotion: LocomotionSettings::default(),
            profile: CharacterProfile::default(),
        }
    }
}

/// Датчик смотрит по локальной -Z. Цель задаётся запросом восприятия.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VisionComponent {
    pub range: f32,
    pub angle_deg: f32,
    pub interval: f32,
    pub eye_offset: [f32; 3],
    pub speed_sensitivity: f32,
    pub crouch_multiplier: f32,
    pub shadow_multiplier: f32,
    pub occlusion: bool,
}

impl Default for VisionComponent {
    fn default() -> Self {
        Self {
            range: 15.0,
            angle_deg: 90.0,
            interval: 0.1,
            eye_offset: [0.0; 3],
            speed_sensitivity: 1.0,
            crouch_multiplier: 0.25,
            shadow_multiplier: 0.4,
            occlusion: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct HearingComponent {
    pub range: f32,
    pub interval: f32,
    pub threshold: f32,
    pub occluded_multiplier: f32,
}

impl Default for HearingComponent {
    fn default() -> Self {
        Self {
            range: 20.0,
            interval: 0.1,
            threshold: 1.0,
            occluded_multiplier: 0.35,
        }
    }
}

fn positive(value: f32) -> bool {
    value.is_finite() && value > 0.0
}

fn fraction(value: f32) -> bool {
    (0.0..=1.0).contains(&value)
}

pub(crate) fn validate_fields(
    player: Option<&PlayerControllerComponent>,
    npc: Option<&NpcControllerComponent>,
    vision: Option<VisionComponent>,
    hearing: Option<HearingComponent>,
) -> Result<(), &'static str> {
    if let Some(v) = vision
        && (!positive(v.range)
            || !positive(v.interval)
            || !positive(v.angle_deg)
            || v.angle_deg > 360.0
            || !v.eye_offset.into_iter().all(f32::is_finite)
            || !v.speed_sensitivity.is_finite()
            || v.speed_sensitivity < 0.0
            || !fraction(v.crouch_multiplier)
            || !fraction(v.shadow_multiplier))
    {
        return Err(
            "vision требует положительные range и interval, угол (0, 360], конечный eye_offset, чувствительность >= 0 и множители в [0, 1]",
        );
    }
    if let Some(h) = hearing
        && (!positive(h.range)
            || !positive(h.interval)
            || !positive(h.threshold)
            || !fraction(h.occluded_multiplier))
    {
        return Err(
            "hearing требует положительные range, interval, threshold и occluded_multiplier в [0, 1]",
        );
    }
    let (l, profile) = match (player, npc) {
        (None, None) => return Ok(()),
        (Some(_), Some(_)) => return Err("player_controller и npc_controller несовместимы"),
        (Some(p), None) => {
            if p.camera.trim().is_empty()
                || !positive(p.sensitivity)
                || !PlayerControllerComponent::PITCH_LIMITS.contains(&p.initial_pitch_deg)
                || !positive(p.third_person_distance)
                || !positive(p.camera_radius)
                || !positive(p.camera_return_speed)
                || !p
                    .first_person_offset
                    .into_iter()
                    .chain(p.third_person_offset)
                    .all(f32::is_finite)
            {
                return Err(
                    "player_controller требует камеру, initial_pitch_deg от -89 до 80, конечные смещения и положительные параметры обзора",
                );
            }
            (&p.locomotion, &p.profile)
        }
        (None, Some(n)) => {
            if !positive(n.arrival_radius) || !positive(n.repath_interval) {
                return Err(
                    "npc_controller требует положительные arrival_radius и repath_interval",
                );
            }
            (&n.locomotion, &n.profile)
        }
    };
    if ![
        l.walk_speed,
        l.run_speed,
        l.crouch_speed,
        l.acceleration,
        l.braking,
        l.turn_speed_deg,
        l.crouch_height_ratio,
        l.crouch_time,
        l.jump_speed,
        l.gravity,
        l.terminal_speed,
        l.heavy_landing_speed,
        l.walk_step_length,
        l.run_step_length,
        l.crouch_step_length,
    ]
    .into_iter()
    .chain(
        [l.diagonal, l.sideways]
            .into_iter()
            .flatten()
            .flat_map(|g| [g.walk, g.run, g.crouch])
            .flatten(),
    )
    .all(positive)
        || l.crouch_height_ratio > 1.0
        || !l.jump_windup.is_finite()
        || l.jump_windup < 0.0
    {
        return Err(
            "locomotion требует положительные конечные значения, crouch_height_ratio <= 1 и jump_windup >= 0",
        );
    }
    if (l.diagonal.is_some() || l.sideways.is_some())
        && (l.run_speed <= l.walk_speed
            || [l.diagonal, l.sideways]
                .into_iter()
                .flatten()
                .any(|g| g.run[0] <= g.walk[0]))
    {
        return Err("locomotion с направлениями требует скорость бега выше ходьбы по каждой оси");
    }
    if !positive(profile.rig_height) {
        return Err("profile.rig_height должен быть положительным и конечным");
    }
    if !profile.brace.is_empty()
        && (profile.brace.trim().is_empty() || profile.brace == profile.motion)
    {
        return Err("profile.brace требует имя отдельного движения или пустую строку");
    }
    if let Some(leg) = profile.leg
        && (!positive(leg.ankle_height)
            || !positive(leg.hip_height)
            || !positive(leg.length)
            || leg.hip_height > profile.rig_height
            || leg.ankle_height >= leg.hip_height
            || leg.length > profile.rig_height)
    {
        return Err(
            "profile.leg требует положительные длину ноги и высоты лодыжки и бедра в пределах роста",
        );
    }
    let required = [&profile.pelvis, &profile.spine, &profile.head]
        .into_iter()
        .chain(&profile.feet)
        .chain(&profile.hands);
    let optional = [&profile.jaw, &profile.hem]
        .into_iter()
        .chain(&profile.palms)
        .chain(&profile.hair)
        .chain(&profile.blink)
        .chain(&profile.gaze)
        .chain(&profile.brow)
        .chain(&profile.smile);
    if !profile.yaw_offset_deg.is_finite()
        || profile
            .model
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
        || profile.motion.trim().is_empty()
        || required.clone().any(|name| name.trim().is_empty())
        || optional
            .clone()
            .any(|name| !name.is_empty() && name.trim().is_empty())
    {
        return Err(
            "profile требует конечный yaw_offset_deg и непустые имена модели, движения и основных костей",
        );
    }
    if !profile.springs.is_empty() {
        // Два канала на одной кости перезаписывают поправки друг друга.
        let mut assigned: std::collections::HashSet<_> = required.chain(optional).collect();
        for spring in &profile.springs {
            if spring.bone.trim().is_empty()
                || !assigned.insert(&spring.bone)
                || !(0.5..=10.0).contains(&spring.frequency_hz)
                || !(0.0..=4.0).contains(&spring.gain)
                || !positive(spring.limit_deg)
                || spring.limit_deg > 90.0
            {
                return Err(
                    "profile.springs требует отдельные кости, frequency_hz 0.5–10, gain 0–4 и limit_deg (0, 90]",
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_character(
    document: &crate::SceneDocument,
    object: &crate::SceneObject,
    indices: &std::collections::HashMap<&str, usize>,
) -> Result<(), crate::SceneError> {
    let error =
        |message: &str| crate::SceneError::new(document.source_label(), Some(&object.id), message);
    let player = object.player_controller.as_deref();
    let npc = object.npc_controller.as_deref();
    validate_fields(player, npc, object.vision, object.hearing).map_err(error)?;
    let Some(profile) = player
        .map(|p| &p.profile)
        .or_else(|| npc.map(|n| &n.profile))
    else {
        return Ok(());
    };
    if object.character_controller.is_none() {
        return Err(error(
            "player_controller и npc_controller требуют character_controller",
        ));
    }
    // У вложенного экземпляра проверим ребёнка после раскрытия.
    let child = |id: &str| {
        if let Some(&index) = indices.get(id) {
            let child = &document.objects[index];
            if child.parent.as_deref() == Some(&object.id) {
                return Ok(Some(child));
            }
        } else if document
            .instances
            .iter()
            .any(|i| i.id == id.split('.').next().unwrap_or_default())
        {
            return Ok(None);
        }
        Err(error(&format!(
            "объект {id:?} должен быть прямым потомком контроллера"
        )))
    };
    if let Some(p) = player
        && let Some(camera) = child(&p.camera)?
        && (camera.camera.is_none() || profile.model.as_ref() == Some(&p.camera))
    {
        return Err(error(
            "player_controller.camera требует отдельную дочернюю камеру",
        ));
    }
    if let Some(id) = &profile.model
        && let Some(model) = child(id)?
        && !model
            .animator
            .as_ref()
            .is_some_and(|animator| animator.matching.iter().any(|m| m.name == profile.motion))
    {
        return Err(error(&format!(
            "profile.model {id:?} требует animator с движением motion matching {:?}",
            profile.motion
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
