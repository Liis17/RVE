//! Щелчки, гизмо, наведение и кисти вдали от нуля и на границе секторов по 1024 м.
use super::*;
use crate::viewport::render::ShownScene;
use engine_scene::{ScenePosition, WorldPosition};

const FAR: f64 = 10_000_000.0;

fn at(x: f64, y: f64, z: f64) -> WorldPosition {
    WorldPosition::from_meters([x, y, z]).unwrap()
}

fn add_cube(h: &mut Harness, position: WorldPosition, scale: f32, parent: Option<&str>) -> String {
    h.state.models.insert("cube.fbx".to_owned(), cube());
    let scene = h.scene_mut();
    let model = VirtualPath::parse("/cube.fbx").unwrap();
    let id = scene
        .create_object(&NewObject::Mesh(model, position.into()), parent)
        .unwrap();
    let mut transform = scene.object(&id).unwrap().transform;
    transform.position = position.into();
    transform.scale = [scale; 3];
    scene.set_transform(&id, transform, None).unwrap();
    scene.select(None);
    id
}

/// Камера вида спереди: ось взгляда идёт по −Z.
fn look(h: &mut Harness, target: WorldPosition, distance: f32) {
    h.state.camera.set_view(View::Front);
    h.state.camera.target = WorldPoint::Exact(target);
    h.state.camera.distance = distance;
    h.panel(Vec::new(), scene_view::show);
}

fn screen(h: &Harness, point: WorldPosition) -> Pos2 {
    let local = WorldPoint::Exact(point)
        .in_view(h.state.camera.origin())
        .unwrap();
    project_scene_panel(h, Vec3::from_array(local))
}

fn world_position(h: &mut Harness, id: &str) -> [f64; 3] {
    let world = h.state.world_mut().unwrap();
    let handle = world.handle(id).unwrap();
    world.world_point(handle).unwrap().to_meters()
}

fn position(h: &Harness, id: &str) -> ScenePosition {
    h.scene().object(id).unwrap().transform.position
}

/// Позиция объекта после записи сцены в файл и чтения обратно.
fn reloaded(h: &Harness, id: &str) -> ScenePosition {
    let text = h.scene().document().to_toml().unwrap();
    let document = engine_scene::SceneDocument::parse("scene.rvescene", &text).unwrap();
    let object = document.objects.iter().find(|object| object.id == id);
    object.unwrap().transform.position
}

#[test]
fn clicks_tell_apart_objects_whose_absolute_f32_positions_are_equal() {
    for x in [FAR, -FAR] {
        for nearer_first in [true, false] {
            let mut h = Harness::new();
            let (near, back) = (at(x, 0.0, FAR + 0.3), at(x, 0.0, FAR));
            let side = at(x + 0.2, 0.0, FAR);
            assert_eq!(
                near.to_meters().map(|v| v as f32),
                [x as f32, 0.0, FAR as f32]
            );
            let mut order = [near, back];
            if !nearer_first {
                order.reverse();
            }
            let ids = order.map(|position| add_cube(&mut h, position, 0.05, None));
            let side_id = add_cube(&mut h, side, 0.05, None);
            look(&mut h, back, 2.0);
            let expected = &ids[usize::from(!nearer_first)];
            h.click(screen(&h, back), scene_view::show);
            assert_eq!(h.scene().selection(), Some(expected.as_str()));
            // Без выделения ручка гизмо не перехватывает щелчок сбоку.
            h.scene_mut().select(None);
            h.click(screen(&h, side), scene_view::show);
            assert_eq!(h.scene().selection(), Some(side_id.as_str()));
        }
    }
}

#[test]
fn click_after_a_sector_change_uses_the_shown_frame_and_reads_its_depth_once() {
    for base in [0.0, 9_999_360.0, -10_000_384.0] {
        let mut h = Harness::new();
        // Два объекта с маской на одном луче: ближний и дальний.
        let (near, back) = (at(base + 511.5, 0.0, 1.0), at(base + 511.5, 0.0, 0.0));
        let near_id = add_cube(&mut h, near, 0.1, None);
        let back_id = add_cube(&mut h, back, 0.1, None);
        look(&mut h, back, 5.0);
        let shown_origin = h.state.camera.origin();
        let shown_camera = h.state.camera.camera();
        let click = screen(&h, back);
        let world = h.state.world_mut().unwrap();
        let masks = [&near_id, &back_id].map(|id| (world.handle(id).unwrap(), 0));
        h.state.shown_scene = Some(ShownScene {
            origin: shown_origin,
            camera: shown_camera,
            size: h.state.scene_view.size,
            lods: Default::default(),
            masks: masks.into_iter().collect(),
        });
        // Кадр ещё на экране, а камера уже перешла границу и смотрит в сторону.
        h.state.camera.target = WorldPoint::Exact(at(base + 514.0, 0.0, 0.0));
        assert_ne!(h.state.camera.origin(), shown_origin);
        h.state.viewport_texture = Some(egui::TextureId::User(1));

        let [width, height] = h.state.scene_view.size;
        let view_projection = shown_camera.view_projection(width, height);
        // Передние грани кубов видны глубиной показанного кадра; пусто — в точке дыра обоих.
        for (surface, expected) in [
            (Some(1.1), Some(&near_id)),
            (Some(0.1), Some(&back_id)),
            (Some(-3.0), None),
        ] {
            h.click(click, scene_view::show);
            let pick = h.state.pending_pick.take().unwrap();
            let mut reads = Vec::new();
            let mut sample = |uv: [f32; 2]| {
                reads.push(uv);
                let point = at(base + 511.5, 0.0, surface.unwrap());
                let local = WorldPoint::Exact(point).in_view(shown_origin).unwrap();
                Ok(Some(
                    view_projection.project_point3(Vec3::from_array(local)).z,
                ))
            };
            pick.apply(&mut h.state, Some(&mut sample));
            assert_eq!(reads.len(), 1, "глубина читается один раз на щелчок");
            assert!(reads[0].into_iter().all(|axis| (axis - 0.5).abs() < 1e-3));
            assert_eq!(h.scene().selection(), expected.map(String::as_str));
        }
        // Без масок глубина не нужна.
        h.state.shown_scene.as_mut().unwrap().masks.clear();
        h.click(click, scene_view::show);
        let pick = h.state.pending_pick.take().unwrap();
        pick.apply(&mut h.state, Some(&mut |_| panic!("лишнее чтение глубины")));
        assert_eq!(h.scene().selection(), Some(near_id.as_str()));
    }
}

#[test]
fn gizmo_moves_a_child_of_a_rotated_parent_across_a_sector_by_centimeters() {
    for base in [0.0, 9_999_360.0, -10_000_384.0] {
        let mut h = Harness::new();
        let scene = h.scene_mut();
        let parent = scene.create_object(&NewObject::Empty, None).unwrap();
        let mut transform = scene.object(&parent).unwrap().transform;
        transform.position = at(base, base + 500.0, 0.0).into();
        transform.rotation = [0.0, 0.0, 90.0];
        scene.set_transform(&parent, transform, None).unwrap();
        // Локальная X родителя смотрит по мировой Y: объект стоит в 5 мм под границей.
        let child = add_cube(&mut h, at(11.995, 0.0, 0.0), 0.01, Some(&parent));
        let start = position(&h, &child);
        let before = world_position(&mut h, &child);
        assert!((before[1] - (base + 511.995)).abs() < 1e-4, "{before:?}");
        h.scene_mut().select(Some(child.as_str()));
        h.state.space = crate::viewport::gizmo::GizmoSpace::Global;
        let center = WorldPosition::from_meters(before).unwrap();
        look(&mut h, center, 0.5);
        let grab = screen(&h, center.translated([0.0, 0.5 * 0.18 * 0.8, 0.0]).unwrap());
        h.drag(
            grab,
            grab - vec2(0.0, 30.0),
            PointerButton::Primary,
            scene_view::show,
        );
        let moved = position(&h, &child);
        let after = world_position(&mut h, &child);
        let shift = after[1] - before[1];
        assert!((0.005..0.05).contains(&shift), "{shift}");
        assert!(after[1] > base + 512.0);
        assert!((after[0] - before[0]).abs() < 1e-4 && (after[2] - before[2]).abs() < 1e-4);
        assert_eq!(moved.to_meters()[1..], start.to_meters()[1..]);
        assert_eq!(reloaded(&h, &child), moved);

        assert!(h.scene_mut().undo());
        assert_eq!(position(&h, &child), start);
        assert!(h.scene_mut().redo());
        assert_eq!(position(&h, &child), moved);
    }
}

#[test]
fn focus_frames_a_far_object_at_its_exact_place() {
    let mut h = Harness::new();
    let place = at(FAR + 0.01, 600.02, -FAR - 0.03);
    let id = add_cube(&mut h, place, 0.02, None);
    h.scene_mut().select(Some(id.as_str()));
    scene_view::focus_selection(&mut h.state);
    let target = h.state.camera.target.to_meters();
    for (target, place) in target.into_iter().zip(place.to_meters()) {
        assert!((target - place).abs() < 1e-3, "{target} {place}");
    }
    h.panel(Vec::new(), scene_view::show);
    h.scene_mut().select(None);
    h.click(screen(&h, place), scene_view::show);
    assert_eq!(h.scene().selection(), Some(id.as_str()));
}

#[test]
fn brush_stroke_over_a_sector_boundary_matches_the_stroke_near_zero() {
    use engine_terrain::ChunkCoord;
    let coords = [ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
    // Мазок вдоль X с центром в локальной точке `center` рельефа, стоящего в `x`.
    let stroke = |x: f64, center: f64| {
        let mut h = terrain_brush_harness();
        let scene = h.scene_mut();
        let id = scene.selection().unwrap().to_owned();
        scene.add_terrain_chunk(&id, coords[1]).unwrap();
        let mut transform = scene.object(&id).unwrap().transform;
        transform.position = at(x, 0.0, 0.0).into();
        scene.set_transform(&id, transform, None).unwrap();
        let focus = at(x + center, 0.0, 128.0);
        h.state.camera.focus(WorldPoint::Exact(focus), 30.0);
        h.state.terrain_tools.tool = 2;
        h.panel(Vec::new(), scene_view::show);
        let encoded = |h: &Harness| {
            let terrains = h.scene().terrains();
            let terrain = terrains.by_path("Terrain.rveterrain").unwrap().terrain();
            coords.map(|coord| terrain.chunk(coord).unwrap().encode().unwrap())
        };
        let before = encoded(&h);
        let from = screen(&h, at(x + center - 5.0, 0.0, 128.0));
        let to = screen(&h, at(x + center + 5.0, 0.0, 128.0));
        h.drag(from, to, PointerButton::Primary, scene_view::show);
        let after = encoded(&h);
        let changed = [0, 1].map(|chunk| before[chunk] != after[chunk]);
        (changed, after)
    };
    // Мазок пересекает границу сектора x = 512 м внутри чанка и точно по шву двух чанков.
    for (x, center, changed) in [(384.0, 128.0, [true, false]), (256.0, 256.0, [true, true])] {
        let near = stroke(x, center);
        assert_eq!(near.0, changed);
        for sectors in [9_765.0, -9_766.0] {
            assert!(stroke(sectors * 1024.0 + x, center) == near);
        }
    }
}
