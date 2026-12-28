//! Персонаж вдали от начала мира: прежний API `f32` двигает точную позу на относительный сдвиг.

use super::*;
use engine_scene::WorldPosition;

const SCENE: &str = r#"
[[assets]]
path = "/player.lua"
[[assets]]
path = "/fail.lua"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "floor"
[objects.transform]
position = [0.0, -0.5, 0.0]
[objects.collider]
shape = "box"
half_extents = [10.0, 0.5, 10.0]
[[objects]]
id = "crate"
[objects.transform]
position = [1.0, 0.5, 0.0]
[objects.collider]
shape = "box"
half_extents = [0.5, 0.5, 0.5]
[objects.rigid_body]
kind = "dynamic"
[[objects]]
id = "player"
[objects.transform]
position = [0.0, 0.8, 0.0]
[objects.character_controller]
radius = 0.3
height = 1.0
step_height = 0.0
push_strength = 1.0
use_gravity = true
[[objects.lite_scripts]]
path = "/fail.lua"
[[objects.lite_scripts]]
path = "/player.lua"
"#;

const WALK: &str = r#"
local Script = {}
function Script:on_update()
  local player = rve.find("player")
  player:move({x=0, y=-0.001, z=0.004})
  player:move({x=0.006, y=-0.001, z=0})
  rve.log("grounded " .. tostring(player:is_grounded()))
end
return Script
"#;

const FAIL: &str = r#"
local Script = {}
function Script:on_update()
  rve.find("player"):move({x=0, y=0, z=0.5})
  error("rolled back")
end
return Script
"#;

/// Сцена, целиком сдвинутая на `meters` по X и Z.
fn walk(meters: f64) -> ([[f64; 3]; 2], usize) {
    let mut scene = Loop::prepare(
        SCENE,
        &[("player.lua", WALK), ("fail.lua", FAIL)],
        &[],
        None,
        |world| {
            for id in ["floor", "crate", "player"] {
                let object = world.handle(id).unwrap();
                let moved = world
                    .exact_world_position(object)
                    .unwrap()
                    .translated([meters, 0.0, meters])
                    .unwrap();
                world.set_exact_world_position(object, moved).unwrap();
            }
            world.recalculate_world_matrices();
        },
    );
    let origin = WorldPosition::from_meters([meters, 0.0, meters]).unwrap();
    let grounded = (0..60).fold(0, |count, _| {
        let messages = scene.step();
        count + usize::from(messages.iter().any(|message| message == "grounded true"))
    });
    let positions = ["player", "crate"].map(|id| {
        let position = scene.world.exact_world_position(scene.handle(id)).unwrap();
        position.relative_to(origin)
    });
    (positions, grounded)
}

#[test]
fn two_moves_per_frame_rollback_push_and_grounding_match_the_origin_far_away() {
    let (near, grounded) = walk(0.0);
    // Перемещение из вызова с ошибкой отменено: остаются 60 кадров по 4 мм.
    assert!((near[0][2] - 60.0 * 0.004).abs() < 1.0e-3, "{near:?}");
    assert!(near[1][0] > 1.01, "персонаж толкает ящик: {near:?}");
    assert!(grounded >= 58, "{grounded}");
    for meters in [10_000_000.0, -10_000_000.0, 512.0] {
        let (far, far_grounded) = walk(meters);
        assert_eq!(far_grounded, grounded);
        for (far, near) in far.iter().flatten().zip(near.iter().flatten()) {
            assert!((far - near).abs() < 1.0e-2, "{meters}: {far} != {near}");
        }
    }
}
