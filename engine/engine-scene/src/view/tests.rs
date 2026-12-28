use super::{ViewEye, WorldCamera};
use crate::camera::Camera;
use crate::{
    LocalLightState, LocalTransform, SceneDocument, SceneFrame, ShadowSettings, ViewOrigin, World,
    WorldPoint, WorldPosition, light::cascade_view_projections,
};
use glam::{Vec3, dvec3};

const FAR: f64 = 10_000_000.0;

fn world(objects: &str) -> World {
    let text = format!("[[assets]]\npath = \"/a.glb\"\n{objects}");
    World::from_document(&SceneDocument::parse("view.rvescene", &text).unwrap()).unwrap()
}

fn object(id: &str, meters: [f64; 3], rest: &str) -> String {
    let (sector, offset) = WorldPosition::from_meters(meters).unwrap().parts();
    format!(
        "[[objects]]\nid = \"{id}\"\n[objects.transform]\n\
         position_parts = {{ sector = {sector:?}, offset = {offset:?} }}\n{rest}\n"
    )
}

const CAMERA: &str = "[objects.camera]\n";
const MESH: &str = "[objects.mesh_renderer]\nmodel = \"/a.glb\"\n";

fn view(world: &mut World) -> SceneFrame {
    let (frame, _) = world.build_frame();
    let origin = frame.world_camera.origin();
    frame.into_view(origin)
}

/// Сцена у нуля и её копия, сдвинутая на целые сектора, дают побитово равный кадр вида.
#[test]
fn far_scene_matches_the_scene_near_zero() {
    let build = |base: f64| {
        let at = |x: f64, y: f64, z: f64| [base + x, y - base, base + z];
        let text = [
            object("camera", at(3.0, 2.0, 9.5), CAMERA),
            object("a", at(0.0, 0.0, 0.0), MESH),
            object("b", at(0.01, 0.0, 0.0), MESH),
            object(
                "parent",
                at(-40.0, 1.5, 7.25),
                "rotation = [10.0, 35.0, -5.0]\nscale = [2.0, 0.5, 1.5]",
            ),
            format!(
                "[[objects]]\nid = \"child\"\nparent = \"parent\"\n[objects.transform]\n\
                 position = [17.3, -4.1, 22.7]\n{MESH}\n"
            ),
            object(
                "lamp",
                at(5.5, 3.0, -8.25),
                "[objects.point_light]\ncolor = [1.0, 1.0, 1.0]\nintensity = 5.0\nrange = 9.0\n",
            ),
            object("mist", at(1.0, 2.0, 3.0), "[objects.volumetric_fog]\n"),
        ]
        .concat();
        let mut world = world(&text);
        let frame = view(&mut world);
        let eye = ViewEye {
            origin: frame.origin,
            position: frame.camera.position,
        };
        let distances = frame
            .meshes
            .iter()
            .map(|mesh| world.lod_distance(mesh.object, eye, 0.7).unwrap())
            .collect::<Vec<_>>();
        (frame, distances)
    };
    let shift = 9766.0 * 1024.0;
    let (near, near_lod) = build(0.0);
    for base in [shift, -shift] {
        let (far, far_lod) = build(base);
        assert_ne!(far.origin, near.origin);
        assert_eq!(far.camera, near.camera);
        assert_eq!(far_lod, near_lod);
        assert_eq!(far.local_lights, near.local_lights);
        assert_eq!(far.meshes.len(), 3);
        for (far, near) in far.meshes.iter().zip(&near.meshes) {
            assert_eq!(far.model, near.model);
        }
        assert_eq!(far.fog_volumes[0].model, near.fog_volumes[0].model);
        let gap = far.meshes[1].model.w_axis.x - far.meshes[0].model.w_axis.x;
        assert!((gap - 0.01).abs() < 1e-4, "{gap}");
    }
}

/// Рядом с глазом ошибка размещения ребёнка не больше миллиметра относительно эталона `f64`.
#[test]
fn rotated_child_stays_within_a_millimetre_of_the_reference() {
    for base in [0.0, FAR, -FAR] {
        let text = [
            object("camera", [base + 511.99, 0.0, base], CAMERA),
            object(
                "parent",
                [base, 0.0, base],
                "rotation = [0.0, 30.0, 0.0]\nscale = [2.0, 2.0, 2.0]",
            ),
            format!(
                "[[objects]]\nid = \"child\"\nparent = \"parent\"\n[objects.transform]\n\
                 position = [250.013, 0.0, 144.349]\n{MESH}\n"
            ),
        ]
        .concat();
        let mut world = world(&text);
        let frame = view(&mut world);
        let (sin, cos) = 30.0_f64.to_radians().sin_cos();
        let (x, z) = (250.013_f32 as f64 * 2.0, 144.349_f32 as f64 * 2.0);
        let parent = WorldPosition::from_meters([base, 0.0, base]).unwrap();
        let eye = WorldPosition::from_meters([base + 511.99, 0.0, base]).unwrap();
        let expected = glam::DVec3::from_array(parent.relative_to(eye))
            + dvec3(cos * x + sin * z, 0.0, cos * z - sin * x);
        assert!(expected.length() < 100.0, "{expected}");
        let actual = frame.meshes[0].model.w_axis.truncate() - frame.camera.position;
        assert!(
            actual.as_dvec3().distance(expected) < 1e-3,
            "{actual} {expected}"
        );
    }
}

/// Непредставимый объект пропадает только из точного вида и только пространственными частями.
#[test]
fn out_of_range_object_keeps_directional_light_and_warns_once() {
    let far = "[[objects]]\nid = \"far\"\n[objects.transform]\nposition = [1e15, 0.0, 0.0]\n";
    let text = format!(
        "{}{far}{MESH}[objects.directional_light]\ncolor = [1.0, 0.5, 0.25]\n\
         [objects.point_light]\ncolor = [1.0, 1.0, 1.0]\nintensity = 5.0\nrange = 9.0\n{}{}",
        object("camera", [0.0; 3], CAMERA),
        object(
            "sky",
            [0.0; 3],
            "[objects.environment]\n[objects.environment.procedural]\nzenith_color = [0.2, 0.3, 0.5]\n\
             horizon_color = [0.8, 0.7, 0.5]\nground_color = [0.1, 0.1, 0.1]\nsun_size_deg = 3.0\n\
             sun_intensity = 2.0\n"
        ),
        object("near", [1.0; 3], MESH),
    );
    let mut world = world(&text);
    let (frame, warnings) = world.build_frame();
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].object_id, "far");
    assert_eq!(frame.clone().into_view(ViewOrigin::Absolute), frame);
    let exact = frame.clone().into_view(frame.world_camera.origin());
    assert_eq!((frame.meshes.len(), exact.meshes.len()), (2, 1));
    assert_eq!((frame.local_lights.len(), exact.local_lights.len()), (1, 0));
    assert_eq!(exact.light, frame.light);
    assert_ne!(exact.light, crate::LightState::default());
    assert_eq!(exact.environment, frame.environment);
    assert!(exact.environment.is_some());

    let (_, warnings) = world.build_frame();
    assert!(warnings.is_empty(), "{warnings:?}");
    let object = world.handle("far").unwrap();
    assert!(world.view_matrix(object, exact.origin).is_none());
    world
        .set_local_transform(
            object,
            LocalTransform {
                position: Vec3::X,
                rotation_deg: Vec3::ZERO,
                scale: Vec3::ONE,
            },
        )
        .unwrap();
    assert_eq!(view(&mut world).meshes.len(), 2);
}

/// Камера вне диапазона получает прежний вид целиком, вместе с дальними объектами.
#[test]
fn out_of_range_camera_uses_the_absolute_view() {
    let text = format!(
        "[[objects]]\nid = \"camera\"\n[objects.transform]\nposition = [1e15, 0.0, 0.0]\n{CAMERA}\
         [[objects]]\nid = \"far\"\n[objects.transform]\nposition = [1e15, 0.0, 0.0]\n{MESH}{}",
        object("near", [1.0; 3], MESH),
    );
    let mut world = world(&text);
    let (frame, warnings) = world.build_frame();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert_eq!(frame.world_camera.origin(), ViewOrigin::Absolute);
    let absolute = frame.clone().into_view(ViewOrigin::Absolute);
    assert_eq!(absolute, frame);
    assert_eq!(absolute.meshes.len(), 2);
}

/// Невалидный базис оставляет прежнюю камеру вместе с её точкой отсчёта.
#[test]
fn invalid_basis_keeps_the_last_valid_exact_camera_and_light() {
    let text = [
        object("camera", [FAR, 0.0, 0.0], CAMERA),
        object(
            "lamp",
            [FAR, 1.0, 0.0],
            "[objects.point_light]\ncolor = [1.0, 1.0, 1.0]\nintensity = 5.0\nrange = 9.0\n",
        ),
    ]
    .concat();
    let mut world = world(&text);
    let before = view(&mut world);
    let camera = world.handle("camera").unwrap();
    world
        .set_exact_world_position(camera, WorldPosition::from_meters([5.0; 3]).unwrap())
        .unwrap();
    let mut transform = *world.local_transform(camera).unwrap();
    transform.scale = Vec3::ZERO;
    world.set_local_transform(camera, transform).unwrap();
    let after = view(&mut world);
    assert_eq!(after.world_camera, before.world_camera);
    assert_eq!(after.origin, before.origin);
    let LocalLightState::Point { position, .. } = after.local_lights[0] else {
        panic!("point light");
    };
    let expected = after.local_light_positions[0]
        .in_view(after.origin)
        .unwrap();
    assert_eq!(position, expected);
}

/// Привязка каскадов к texel-ам принадлежит миру: соседняя точка отсчёта даёт те же матрицы.
#[test]
fn cascades_do_not_move_when_the_view_origin_changes() {
    let lens = Camera {
        position: Vec3::ZERO,
        target: Vec3::NEG_Z,
        up: Vec3::Y,
        fov_narrow: 0.8,
        near: 0.1,
        far: 200.0,
    };
    let eye = WorldPosition::from_meters([FAR + 511.0, 3.0, -FAR]).unwrap();
    let camera = WorldCamera::new(
        WorldPoint::Exact(eye),
        Vec3::new(0.3, -0.2, -0.9).normalize(),
        lens,
    );
    let settings = ShadowSettings {
        distance: 60.0,
        cascades: 3,
    };
    let direction = Vec3::new(0.4, -1.0, 0.2);
    let origin = camera.origin();
    let ViewOrigin::Relative(center) = origin else {
        panic!("exact origin");
    };
    let next = ViewOrigin::Relative(center.translated([1024.0, 0.0, 0.0]).unwrap());
    let cascades = |origin| {
        let camera = camera.in_view(origin).unwrap();
        cascade_view_projections(camera, origin, 1.5, direction, settings, 2048)
    };
    let (a, b) = (cascades(origin), cascades(next));
    assert_eq!(a.len(), 3);
    for point in [[0.0, 0.0, -5.0], [4.0, -1.0, -30.0]] {
        let point = WorldPoint::Exact(eye.translated(point).unwrap());
        let [here, there] =
            [origin, next].map(|origin| Vec3::from_array(point.in_view(origin).unwrap()));
        for (a, b) in a.iter().zip(&b) {
            let (a, b) = (a.project_point3(here), b.project_point3(there));
            // Меньше десятой доли texel-а.
            assert!(((a - b) * 1024.0).abs().max_element() < 0.1, "{a} {b}");
        }
    }
}
