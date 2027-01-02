//! Проектор: форма луча и картинка или видео, которые `spot_light` того же объекта проецирует на
//! сцену.

use crate::ObjectHandle;
use crate::document::{
    SceneError, SceneObject, option_virtual_path_serde, require_asset_path, require_extension,
};
use engine_files::VirtualPath;
use glam::{Mat4, Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Форма луча проектора.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectorShape {
    /// Круглое пятно: картинка заполняет круг, её края обрезаны.
    #[default]
    Cone,
    /// Прямоугольник с пропорциями картинки, вписанный во внешний конус.
    Rect,
}

impl ProjectorShape {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Проекция через `spot_light` того же объекта. Цвет, яркость, дальность, углы и тени задаёт
/// `spot_light`; без `image` и `video` луч белый.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ProjectorComponent {
    #[serde(skip_serializing_if = "ProjectorShape::is_default")]
    pub shape: ProjectorShape,
    #[serde(
        with = "option_virtual_path_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub image: Option<VirtualPath>,
    /// Видео без звука; вместе с `image` не задаётся.
    #[serde(
        with = "option_virtual_path_serde",
        skip_serializing_if = "Option::is_none"
    )]
    pub video: Option<VirtualPath>,
    /// Повторять видео; без повтора остаётся последний кадр.
    #[serde(rename = "loop", skip_serializing_if = "is_true")]
    pub looped: bool,
    /// Идёт ли видео; остановленное показывает текущий кадр.
    #[serde(skip_serializing_if = "is_true")]
    pub playing: bool,
}

impl Default for ProjectorComponent {
    fn default() -> Self {
        Self {
            shape: ProjectorShape::default(),
            image: None,
            video: None,
            looped: true,
            playing: true,
        }
    }
}

fn is_true(value: &bool) -> bool {
    *value
}

impl ProjectorComponent {
    pub fn source(&self) -> ProjectorSourceKind {
        if self.image.is_some() {
            ProjectorSourceKind::Image
        } else if self.video.is_some() {
            ProjectorSourceKind::Video
        } else {
            ProjectorSourceKind::None
        }
    }

    /// Файл источника: картинка или видео.
    pub fn file(&self) -> Option<&VirtualPath> {
        self.image.as_ref().or(self.video.as_ref())
    }
}

/// Вид источника проектора; путь хранит компонент объекта.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectorSourceKind {
    /// Белый луч.
    None,
    Image,
    Video,
}

/// Проектор источника `LocalLightState::Spot` в кадре.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectorState {
    pub object: ObjectHandle,
    pub shape: ProjectorShape,
    pub source: ProjectorSourceKind,
    /// Единичный вектор «вправо по картинке», если смотреть вдоль луча; перпендикулярен
    /// `direction` источника. Направление вверх — `cross(right, direction)`.
    pub right: [f32; 3],
}

/// Расширения `projector.video`.
pub const VIDEO_EXTENSIONS: [&str; 3] = ["mp4", "m4v", "mov"];

/// Есть ли у пути расширение из [`VIDEO_EXTENSIONS`].
pub fn is_video_path(path: &str) -> bool {
    let extension = path.rsplit_once('.').map_or("", |(_, end)| end);
    VIDEO_EXTENSIONS
        .iter()
        .any(|supported| extension.eq_ignore_ascii_case(supported))
}

/// Меньший синус угла между лучом и осью «вверх» не задаёт поворот картинки.
const MIN_UP_SINE: f32 = 1e-3;

/// «Вправо по картинке» для луча `direction`. Верх картинки — ось Y объекта; вектор получен
/// векторным произведением, поэтому отрицательный масштаб не зеркалит картинку. Ось Y, сжатую
/// в ноль или параллельную лучу, заменяет ось Y поворота без масштаба.
pub(crate) fn projector_right(matrix: Mat4, rotation: Quat, direction: [f32; 3]) -> [f32; 3] {
    let direction = Vec3::from_array(direction);
    [matrix.y_axis.truncate(), rotation * Vec3::Y]
        .into_iter()
        .filter_map(Vec3::try_normalize)
        .map(|up| direction.cross(up))
        .find(|right| right.length() > MIN_UP_SINE)
        .map_or_else(|| direction.any_orthonormal_vector(), Vec3::normalize)
        .to_array()
}

pub(crate) fn validate_projector(
    source: &str,
    object_id: &str,
    assets: &HashSet<VirtualPath>,
    projector: &ProjectorComponent,
) -> Result<(), SceneError> {
    if let Some(image) = &projector.image {
        require_asset_path(source, object_id, assets, image, "projector.image")?;
        require_extension(source, object_id, image, "png", "projector.image")?;
    }
    if let Some(video) = &projector.video {
        let error = |message: String| Err(SceneError::new(source, Some(object_id), message));
        if projector.image.is_some() {
            return error("projector: задайте либо image, либо video".to_owned());
        }
        require_asset_path(source, object_id, assets, video, "projector.video")?;
        if !is_video_path(video.as_str()) {
            return error(format!(
                "projector.video /{video} должен иметь расширение .mp4, .m4v или .mov"
            ));
        }
    }
    Ok(())
}

pub(crate) fn validate_projector_light(
    source: &str,
    object: &SceneObject,
) -> Result<(), SceneError> {
    if object.projector.is_some() && object.spot_light.is_none() {
        return Err(SceneError::new(
            source,
            Some(&object.id),
            "projector требует spot_light на том же объекте",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{LocalLightState, LocalTransform, SceneDocument, World};

    const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
    const IMAGE: &str = "[[assets]]\npath = \"/img/slide.png\"\n";
    const VIDEO: &str = "[[assets]]\npath = \"/clip.MOV\"\n";

    fn parse(text: &str) -> Result<SceneDocument, SceneError> {
        SceneDocument::parse("projector.rvescene", text)
    }

    fn scene(projector: &str) -> String {
        format!(
            "{IMAGE}{CAMERA}[[objects]]\nid = \"beam\"\n[objects.spot_light]\n[objects.projector]\n{projector}"
        )
    }

    /// Направление луча и проектор единственного spot-источника кадра.
    fn beam(world: &mut World) -> (Vec3, ProjectorState) {
        match world.build_frame().0.local_lights[..] {
            [
                LocalLightState::Spot {
                    direction,
                    projector: Some(projector),
                    ..
                },
            ] => (Vec3::from_array(direction), projector),
            ref lights => panic!("ожидался один проектор: {lights:?}"),
        }
    }

    fn beam_at(rotation_deg: [f32; 3], scale: [f32; 3]) -> (Vec3, Vec3) {
        let mut world = World::from_document(&parse(&scene("")).unwrap()).unwrap();
        let handle = world.handle("beam").unwrap();
        world
            .set_local_transform(
                handle,
                LocalTransform {
                    rotation_deg: rotation_deg.into(),
                    scale: scale.into(),
                    ..LocalTransform::default()
                },
            )
            .unwrap();
        let (direction, projector) = beam(&mut world);
        (direction, Vec3::from_array(projector.right))
    }

    #[track_caller]
    fn assert_beam(actual: (Vec3, Vec3), direction: Vec3, right: Vec3) {
        assert!(
            actual.0.abs_diff_eq(direction, 1e-5) && actual.1.abs_diff_eq(right, 1e-5),
            "{actual:?}"
        );
    }

    #[test]
    fn component_round_trips_and_omits_defaults() {
        let document = parse(&scene("shape = \"rect\"\nimage = \"/img/slide.png\"\n")).unwrap();
        let projector = document.objects[1].projector.clone().unwrap();
        assert_eq!(projector.shape, ProjectorShape::Rect);
        assert_eq!(projector.image.as_ref().unwrap().as_str(), "img/slide.png");
        let saved = document.to_toml().unwrap();
        assert_eq!(
            parse(&saved).unwrap().objects[1].projector,
            Some(projector),
            "{saved}"
        );

        let document = parse(&scene("")).unwrap();
        let saved = document.to_toml().unwrap();
        for field in ["shape", "image", "video", "loop", "playing"] {
            assert!(!saved.contains(field), "{saved}");
        }
        assert_eq!(
            parse(&saved).unwrap().objects[1].projector,
            Some(ProjectorComponent::default())
        );

        let old = parse(&format!(
            "{CAMERA}[[objects]]\nid = \"s\"\n[objects.spot_light]\n"
        ));
        assert!(!old.unwrap().to_toml().unwrap().contains("projector"));
    }

    #[test]
    fn video_round_trips_and_plays_in_a_loop_by_default() {
        for (fields, expected) in [
            ("", [true, true]),
            ("loop = false\n", [false, true]),
            ("playing = false\n", [true, false]),
        ] {
            let text = scene(&format!("video = \"/clip.MOV\"\n{fields}"));
            let document = parse(&format!("{VIDEO}{text}")).unwrap();
            let projector = document.objects[1].projector.clone().unwrap();
            assert_eq!([projector.looped, projector.playing], expected);
            assert_eq!(projector.source(), ProjectorSourceKind::Video);
            assert_eq!(projector.video.as_ref().unwrap().as_str(), "clip.MOV");
            let saved = document.to_toml().unwrap();
            assert_eq!(saved.contains("loop"), !expected[0], "{saved}");
            assert_eq!(saved.contains("playing"), !expected[1], "{saved}");
            assert_eq!(parse(&saved).unwrap().objects[1].projector, Some(projector));
        }
    }

    #[test]
    fn invalid_components_are_rejected() {
        for (text, expected) in [
            (scene("image = \"/img/other.png\"\n"), "[[assets]]"),
            (
                scene("image = \"/img/slide.jpg\"\n").replace("slide.png", "slide.jpg"),
                ".png",
            ),
            (scene("shape = \"square\"\n"), "square"),
            (scene("video = \"/a.mp4\"\n"), "[[assets]]"),
            (scene("video = \"/img/slide.png\"\n"), ".mp4"),
            (
                format!(
                    "{VIDEO}{}",
                    scene("image = \"/img/slide.png\"\nvideo = \"/clip.MOV\"\n")
                ),
                "либо image, либо video",
            ),
            (
                scene("").replace("[objects.spot_light]\n", ""),
                "spot_light",
            ),
            (
                scene("").replace("[objects.spot_light]", "[objects.point_light]"),
                "spot_light",
            ),
        ] {
            let error = parse(&text).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn frame_carries_the_component_and_plain_spots_have_none() {
        let text = scene("shape = \"rect\"\nimage = \"/img/slide.png\"\n");
        let mut world = World::from_document(&parse(&text).unwrap()).unwrap();
        let handle = world.handle("beam").unwrap();
        assert!(world.object(handle).unwrap().projector.is_some());
        let (_, state) = beam(&mut world);
        assert_eq!(state.object, handle);
        assert_eq!(state.shape, ProjectorShape::Rect);
        assert_eq!(state.source, ProjectorSourceKind::Image);

        let plain = scene("").replace("[objects.projector]\n", "");
        let mut world = World::from_document(&parse(&plain).unwrap()).unwrap();
        assert!(matches!(
            world.build_frame().0.local_lights[..],
            [LocalLightState::Spot {
                projector: None,
                ..
            }]
        ));
    }

    #[test]
    fn beam_follows_local_minus_z_and_roll_turns_the_image() {
        const ONE: [f32; 3] = [1.0; 3];
        assert_beam(beam_at([0.0; 3], ONE), Vec3::NEG_Z, Vec3::X);
        assert_beam(beam_at([0.0, 0.0, 90.0], ONE), Vec3::NEG_Z, Vec3::Y);
        assert_beam(beam_at([-90.0, 0.0, 0.0], ONE), Vec3::NEG_Y, Vec3::X);
        assert_beam(beam_at([90.0, 0.0, 0.0], ONE), Vec3::Y, Vec3::X);
    }

    #[test]
    fn negative_scale_never_mirrors_the_image() {
        let none = [0.0; 3];
        assert_beam(beam_at(none, [-2.0, 3.0, 0.5]), Vec3::NEG_Z, Vec3::X);
        // Ось Y объекта смотрит вниз: картинка перевёрнута на 180°, но не отражена.
        assert_beam(beam_at(none, [1.0, -1.0, 1.0]), Vec3::NEG_Z, Vec3::NEG_X);
        // Луч развёрнут назад, верх картинки прежний.
        assert_beam(beam_at(none, [1.0, 1.0, -1.0]), Vec3::Z, Vec3::NEG_X);
        for scale in [[-2.0, 3.0, 0.5], [1.0, -1.0, 1.0], [1.0, 1.0, -1.0]] {
            let (direction, right) = beam_at([20.0, 35.0, 50.0], scale);
            let up = right.cross(direction);
            let expected = crate::quat_from_yxz_degrees(Vec3::new(20.0, 35.0, 50.0))
                * (Vec3::Y * scale[1].signum());
            assert!(up.abs_diff_eq(expected, 1e-5), "{scale:?}: {up}");
        }
    }

    #[test]
    fn collapsed_up_axis_falls_back_to_the_rotation() {
        let rotation = [20.0, 35.0, 50.0];
        for scale in [[1.0, 0.0, 1.0], [0.0, 0.0, 1.0], [-1.0, 0.0, 1.0]] {
            let expected = beam_at(rotation, [1.0; 3]);
            assert_beam(beam_at(rotation, scale), expected.0, expected.1);
        }

        // Сплюснутый родитель делает ось Y наклонённого проектора параллельной лучу.
        let text = format!(
            "{CAMERA}[[objects]]\nid = \"flat\"\n[objects.transform]\nscale = [1.0, 0.0, 1.0]\n\
             [[objects]]\nid = \"beam\"\nparent = \"flat\"\n[objects.transform]\nrotation = [-45.0, 0.0, 0.0]\n\
             [objects.spot_light]\n[objects.projector]\n"
        );
        let mut world = World::from_document(&parse(&text).unwrap()).unwrap();
        let (direction, projector) = beam(&mut world);
        assert_beam(
            (direction, Vec3::from_array(projector.right)),
            Vec3::NEG_Z,
            Vec3::X,
        );
    }

    #[test]
    fn beam_parallel_to_every_up_axis_still_gets_a_unit_basis() {
        for direction in [Vec3::Y, Vec3::NEG_Y] {
            let right = Vec3::from_array(projector_right(
                Mat4::IDENTITY,
                Quat::IDENTITY,
                direction.to_array(),
            ));
            assert!((right.length() - 1.0).abs() < 1e-5);
            assert!(right.dot(direction).abs() < 1e-5);
        }
    }

    #[test]
    fn view_transform_keeps_the_basis() {
        let text = scene("").replace(
            "id = \"beam\"\n",
            "id = \"beam\"\n[objects.transform]\nposition = [5000.0, 2.0, 1.0]\nrotation = [10.0, 20.0, 30.0]\n",
        );
        let mut world = World::from_document(&parse(&text).unwrap()).unwrap();
        let frame = world.build_frame().0;
        let (world_direction, state) = beam(&mut world);
        let handle = world.handle("beam").unwrap();
        let origin = crate::ViewOrigin::around(world.world_point(handle).unwrap().exact().unwrap());
        let [
            LocalLightState::Spot {
                direction,
                projector,
                ..
            },
        ] = frame.into_view(origin).local_lights[..]
        else {
            panic!("проектор пропал из вида");
        };
        assert_eq!(Vec3::from_array(direction), world_direction);
        assert_eq!(projector, Some(state));
    }
}
