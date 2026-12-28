use super::{ExactCache, PRECISION_TOLERANCE_M, ScenePosition};
use crate::{SceneDocument, SceneTransform, World};
use engine_core::position::WorldPosition;

const CAMERA: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n";
const LAST: f32 = 512.0_f32.next_down();

fn exact(meters: [f64; 3]) -> WorldPosition {
    WorldPosition::from_meters(meters).unwrap()
}

fn scene(transform: &str) -> String {
    format!("{CAMERA}[[objects]]\nid = \"far\"\n[objects.transform]\n{transform}\n")
}

fn parse(transform: &str) -> SceneDocument {
    SceneDocument::parse("far.rvescene", &scene(transform)).unwrap()
}

fn far(document: &SceneDocument) -> ScenePosition {
    document.objects[1].transform.position
}

/// Несколько циклов записи и чтения не меняют канонические части ни на одной оси.
fn assert_round_trips(position: ScenePosition, parts_field: bool) {
    let mut document = parse("");
    document.objects[1].transform.position = position;
    for _ in 0..3 {
        let text = document.to_toml().unwrap();
        assert_eq!(text.contains("position_parts"), parts_field, "{text}");
        document = SceneDocument::parse("far.rvescene", &text).unwrap();
        assert_eq!(far(&document), position);
        assert_eq!(
            far(&document).exact().unwrap().parts(),
            position.exact().unwrap().parts()
        );
    }
}

#[test]
fn explicit_input_uses_the_old_field_only_when_it_restores_every_part() {
    for (meters, parts_field) in [
        (100.1, false),
        (2000.25, false),
        (-512.0, false),
        (512.0, false),
        (600.1, true),
        (1000.01, true),
        (1234.56, true),
        (-600.1, true),
        (10_000_000.01, true),
        (-10_000_000.01, true),
    ] {
        for axis in 0..3 {
            let position = ScenePosition::from([1.5, -2.25, 3.0])
                .with_axis_meters(axis, meters)
                .unwrap();
            assert_eq!(position.needs_parts(), parts_field, "{meters}");
            let mut expected = [1.5, -2.25, 3.0];
            expected[axis] = meters;
            assert_eq!(position.exact(), Some(exact(expected)));
            assert_round_trips(position, parts_field);
        }
    }
    let boundary = f64::from(LAST);
    assert_round_trips(exact([boundary, -boundary, 0.0]).into(), false);
    let last = WorldPosition::from_parts([i32::MAX, i32::MIN, 0], [LAST, -512.0, 0.0]).unwrap();
    assert_round_trips(last.into(), true);
}

#[test]
fn old_field_keeps_its_f32_value() {
    let document = parse("position = [600.1, 0.0, -0.0]");
    assert_eq!(far(&document), [600.1, 0.0, -0.0]);
    assert!(!far(&document).needs_parts());
    let text = document.to_toml().unwrap();
    assert!(!text.contains("position_parts"));
    let again = SceneDocument::parse("far.rvescene", &text).unwrap();
    assert_eq!(
        far(&again).to_array().map(f32::to_bits),
        [600.1_f32, 0.0, -0.0].map(f32::to_bits)
    );
    // Явный ввод того же числа точнее значения f32.
    let typed = far(&document).with_axis_meters(0, 600.1).unwrap();
    assert_ne!(typed, far(&document));

    // Конечные f32 вне охвата точных координат читаются и пишутся без насыщения.
    let huge = parse("position = [1e20, 1.0, -3e30]");
    assert_eq!(far(&huge), [1e20, 1.0, -3e30]);
    assert_eq!(far(&huge).exact(), None);
    let text = huge.to_toml().unwrap();
    assert_eq!(
        far(&SceneDocument::parse("far.rvescene", &text).unwrap()),
        far(&huge)
    );
    assert_eq!(far(&huge).with_axis_meters(1, 600.1), None);
    assert_eq!(
        far(&huge).with_axis_meters(1, 2.0).unwrap(),
        [1e20, 2.0, -3e30]
    );
}

#[test]
fn parts_are_read_canonically() {
    let document =
        parse("position_parts = { sector = [9766, 0, 0], offset = [-383.99, 0.0, 0.0] }");
    assert_eq!(
        far(&document).exact(),
        Some(exact([10_000_000.01, 0.0, 0.0]))
    );
    assert_eq!(
        far(&document).exact().unwrap().parts(),
        ([9766, 0, 0], [-383.99, 0.0, 0.0])
    );
    // Части, которые f32 передаёт точно, — та же позиция, что и прежнее поле.
    let plain = parse("position_parts = { sector = [1, 0, 0], offset = [0.0, 2.0, 0.0] }");
    assert_eq!(far(&plain), [1024.0, 2.0, 0.0]);
}

#[test]
fn invalid_records_are_rejected_with_a_reason() {
    for (transform, reason) in [
        (
            "position = [0, 0, 0]\nposition_parts = { sector = [0, 0, 0], offset = [0, 0, 0] }",
            "взаимно исключают",
        ),
        (
            "position_parts = { sector = [0, 0, 0], offset = [512.0, 0, 0] }",
            "[-512, 512)",
        ),
        (
            "position_parts = { sector = [0, 0, 0], offset = [0, nan, 0] }",
            "[-512, 512)",
        ),
        (
            "position_parts = { sector = [0, 0, 0], offset = [0, 0, -inf] }",
            "[-512, 512)",
        ),
        (
            "position_parts = { sector = [0, 0], offset = [0, 0, 0] }",
            "sector",
        ),
        (
            "position_parts = { sector = [0, 0, 0], offset = [0, 0] }",
            "offset",
        ),
        ("position_parts = { sector = [0, 0, 0] }", "offset"),
        (
            "position_parts = { sector = [2147483648, 0, 0], offset = [0, 0, 0] }",
            "sector",
        ),
        (
            "position_parts = { sector = [0.5, 0, 0], offset = [0, 0, 0] }",
            "sector",
        ),
        (
            "position_parts = { sector = [0, 0, 0], offset = [0, 0, 0], scale = 1 }",
            "scale",
        ),
        ("position = [nan, 0, 0]", "position"),
    ] {
        let error = SceneDocument::parse("far.rvescene", &scene(transform)).unwrap_err();
        assert_eq!(error.source, "far.rvescene");
        assert!(error.message.contains(reason), "{transform}: {error}");
    }
}

#[test]
fn old_writes_replace_only_changed_axes() {
    let start = ScenePosition::from(exact([10_000_000.01, 600.1, -1000.01]));
    let shown = start.to_array();
    assert_eq!(start.merged(shown), start);
    let fallen = start.merged([shown[0], -3.5, shown[2]]);
    assert_eq!(fallen.exact(), Some(exact([10_000_000.01, -3.5, -1000.01])));
    assert_eq!(
        start.with_axis_meters(0, 10_000_000.0).unwrap().exact(),
        Some(exact([10_000_000.0, 600.1, -1000.01]))
    );
    assert_eq!(start.with_axis_meters(0, f64::NAN), None);
    assert_eq!(start.with_axis_meters(0, 1e300), None);
    assert_eq!(start.merged([1e30, 0.0, 0.0]), [1e30, 0.0, 0.0]);
}

#[test]
fn warnings_name_an_object_and_respect_the_threshold() {
    let warned = parse("position_parts = { sector = [9766, 0, 0], offset = [-383.99, 0, 0] }")
        .precision_warning()
        .unwrap();
    assert_eq!(warned.source, "far.rvescene");
    assert_eq!(warned.object_id, "far");
    assert!(
        warned.message.contains("position_parts"),
        "{}",
        warned.message
    );
    assert_eq!(
        parse("position = [600.1, 5.0, 0.0]").precision_warning(),
        None
    );

    // Сумма двух f32 округляется к соседнему f32: расхождение равно смещению ребёнка.
    let child = |offset: f32| {
        let text = format!(
            "{}[[objects]]\nid = \"child\"\nparent = \"far\"\n[objects.transform]\nposition = [{offset:?}, 0.0, 0.0]\n",
            scene("position = [4096.0, 0.0, 0.0]")
        );
        SceneDocument::parse("sum.rvescene", &text)
            .unwrap()
            .precision_warning()
    };
    let limit = PRECISION_TOLERANCE_M as f32;
    assert_eq!(child(limit * 0.95), None);
    let warned = child(limit * 1.05).unwrap();
    assert_eq!(warned.object_id, "child");
    assert!(warned.message.contains("0,1 мм"), "{}", warned.message);
}

#[test]
fn transform_defaults_and_cache_size_stay_bounded() {
    assert_eq!(SceneTransform::default().position, ScenePosition::ZERO);
    assert!(size_of::<ScenePosition>() <= 28);
    assert!(size_of::<ExactCache>() <= 256);
    let world = World::from_document(&parse("position = [1e20, 0.0, 0.0]")).unwrap();
    let object = world.handle("far").unwrap();
    assert_eq!(world.exact_world_position(object), None);
    assert_eq!(world.exact_local_position(object), None);
}
