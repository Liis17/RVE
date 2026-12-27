//! Примеры следа из публичной документации на настоящих лучах физики.

use super::*;

/// Пол, ступень выше и разрыв без опоры перед вторым полом. Меч направлен остриём вниз.
const GROUND: &str = r#"
[[assets]]
path = "/sword.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "floor"
[objects.transform]
position = [-1.0, -0.5, 0.0]
[objects.collider]
half_extents = [1.0, 0.5, 1.0]
[[objects]]
id = "step"
[objects.transform]
position = [0.5, -0.4, 0.0]
[objects.collider]
half_extents = [0.5, 0.5, 1.0]
[[objects]]
id = "far"
[objects.transform]
position = [2.5, -0.5, 0.0]
[objects.collider]
half_extents = [0.5, 0.5, 1.0]
"#;

/// Пример страницы: сцена меча и скрипт с номером `index`.
fn example(index: usize) -> Loop {
    let block = |page: &str, language: &str, index: usize| {
        page.split(&format!("```{language}"))
            .nth(index + 1)
            .and_then(|block| block.split("```").next())
            .unwrap()
            .replace("\r\n", "\n")
    };
    let scene = block(
        include_str!("../../../../../../engine-docs/scenes/ribbons.md"),
        "toml",
        1,
    )
    .replace(
        "id = \"sword\"\n",
        "id = \"sword\"\n[objects.transform]\nrotation = [0.0, 0.0, 180.0]\n[[objects.lite_scripts]]\npath = \"/sword.lua\"\n",
    );
    let script = block(
        include_str!("../../../../../../engine-docs/scripting/lua/ribbons.md"),
        "lua",
        index,
    );
    Loop::new(&format!("{GROUND}{scene}"), &[("sword.lua", &script)])
}

#[test]
fn documented_groove_follows_uneven_ground_and_breaks_over_a_gap() {
    let mut scene = example(0);
    let groove = scene.handle("groove");
    // Остриё проходит 4 метра рывками по полметра.
    for step in 0..=8 {
        scene.move_to("sword", Vec3::new(-1.0 + step as f32 * 0.5, 1.25, 0.0));
        assert_eq!(scene.step(), Vec::<String>::new());
    }
    let points = scene.world.object(groove).unwrap().trail.points();
    assert!(points.len() > 40, "{}", points.len());
    for point in points {
        let [x, y, _] = point.edges[0].to_meters().map(|meters| meters as f32);
        assert!(!(1.02..1.98).contains(&x), "точка над разрывом: {x}");
        if (0.02..0.98).contains(&x) {
            assert!((y - 0.1).abs() < 1e-3, "точка на ступени: {x} {y}");
        } else if !(-0.02..2.0).contains(&x) {
            assert!(y.abs() < 1e-3, "точка на полу: {x} {y}");
        }
        assert!(point.normal.distance(Vec3::Y) < 1e-3);
    }
    let sections = |far: bool| {
        points
            .iter()
            .filter(|point| (point.edges[0].to_meters()[0] > 1.5) == far)
            .map(|point| point.section)
            .collect::<std::collections::BTreeSet<_>>()
    };
    assert_eq!((sections(false).len(), sections(true).len()), (1, 1));
    assert!(sections(false).is_disjoint(&sections(true)));
}

#[test]
fn documented_swing_draws_an_arc_only_while_the_blade_moves() {
    let mut scene = example(1);
    let sword = scene.handle("sword");
    let mut lengths = Vec::new();
    for _ in 0..60 {
        assert_eq!(scene.step(), Vec::<String>::new());
        scene.world.recalculate_world_matrices();
        scene.world.advance_trails(DT);
        lengths.push(scene.world.object(sword).unwrap().trail.points().len());
    }
    assert!(lengths[..8].iter().max().unwrap() >= &5, "{lengths:?}");
    assert_eq!(lengths[59], 0, "дуга погасла: {lengths:?}");
}
