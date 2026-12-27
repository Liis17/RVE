use super::*;
use engine_scene::WorldPosition;
use rve_sdk::{Context, Params, QueryOptions, Script};

const SCENE: &str = r#"
[[assets]]
path="/precise.lua"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="parent"
[objects.spline]
[[objects.spline.points]]
position=[0.0,0.0,0.0]
[[objects.spline.points]]
position=[0.5,0.0,0.0]
[objects.trail_renderer]
[[objects]]
id="child"
parent="parent"
[objects.transform]
position=[0.125,0.0,0.0]
[[objects]]
id="target"
static=true
[objects.collider]
shape="sphere"
radius=0.5
[[objects]]
id="probe"
[[objects.lite_scripts]]
path="/precise.lua"
"#;

fn position(x: f64) -> WorldPosition {
    WorldPosition::from_meters([x, -x, x]).unwrap()
}

#[test]
fn precise_lua_orders_edits_and_preserves_the_world_axes_shown_before_parent_motion() {
    let script = r#"
local Script={}
function Script:on_update()
 local p,c=rve.find("parent"),rve.find("child")
 local old=c:get_world_position()
 local exact=c:get_world_position64()
 assert(math.abs(exact.x-10000000.135)<0.00002)
 local a={x=10000000.31,y=-10000000.31,z=10000000.31}
 assert(p:set_world_position64(a))
 assert(p:set_local_position64({x=0,y=0,z=0}))
 assert(p:get_local_position64().x==0)
 assert(math.abs(p:get_world_position64().x-10000000.01)<0.00002)
 assert(c:set_world_position64({x=3,y=4,z=5}))
 assert(c:set_world_position(old))
 assert(not rve.find("target"):set_world_position64(a))
 assert(not rve.find("target"):set_local_position64(a))
 for _,v in ipairs({0/0,math.huge,1e20}) do
  assert(not pcall(function() p:set_local_position64({x=v,y=0,z=0}) end))
 end
 rve.log("precise")
end
return Script
"#;
    let mut scene = Loop::prepare(SCENE, &[("precise.lua", script)], &[], None, |world| {
        world
            .set_exact_local_position(world.handle("parent").unwrap(), position(10_000_000.01))
            .unwrap();
    });
    let before = scene
        .world
        .current_exact_world_position(scene.handle("child"))
        .unwrap();
    assert_eq!(scene.step(), ["precise"]);
    assert_eq!(
        scene
            .world
            .current_exact_world_position(scene.handle("parent")),
        Some(position(10_000_000.31))
    );
    let after = scene
        .world
        .current_exact_world_position(scene.handle("child"))
        .unwrap();
    assert!(
        after
            .relative_to(before)
            .into_iter()
            .all(|d| d.abs() <= 0.00004)
    );
}

struct Probe;
fn probe(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Probe))
}
impl Script for Probe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let object = ctx.find("parent").unwrap();
        let target = ctx.find("target").unwrap();
        let p = target.world_position64(ctx).unwrap();
        assert!(!target.set_local_position64(ctx, p));
        assert!(!object.set_world_position64(ctx, [1e30; 3]));
        let before = object.world_position64(ctx).unwrap();
        let sample = object.sample_spline64(ctx, 0.5).unwrap().unwrap();
        assert!((sample.position[0] - before[0] - 0.25).abs() < 0.00002);
        assert_eq!(
            sample.position,
            object
                .sample_spline_distance64(ctx, 0.25)
                .unwrap()
                .unwrap()
                .position
        );
        object
            .add_trail_point64(ctx, p, rve_sdk::Vec3::new(0., 1., 0.))
            .unwrap();
        ctx.play_clip64(
            "audio/sample.wav",
            rve_sdk::ClipOptions64 {
                position: Some(p),
                ..Default::default()
            },
        )
        .unwrap();
        let shown = object.world_position(ctx).unwrap();
        assert!(object.set_local_position64(ctx, p));
        let transform = object.transform(ctx).unwrap();
        assert!(object.set_transform(ctx, transform));
        assert_eq!(object.local_position64(ctx), Some(p));
        assert!(object.set_world_position64(ctx, p));
        assert!(object.set_world_position(ctx, shown));
        assert_eq!(ctx.physics().contact_point64(), None);
        let origin = [p[0] - 2., p[1], p[2]];
        let hit = ctx
            .physics()
            .raycast64(origin, [1., 0., 0.], 4.)
            .unwrap()
            .unwrap();
        assert!((hit.point[0] - (p[0] - 0.5)).abs() < 0.00004);
        let hits = ctx
            .physics()
            .raycast_all64(origin, [1., 0., 0.], 4., QueryOptions::default())
            .unwrap();
        assert_eq!(hits, [hit]);
        assert_eq!(
            ctx.physics()
                .overlap_sphere64(p, 0.2, QueryOptions::default())
                .unwrap()
                .len(),
            1
        );
        let cast = ctx
            .physics()
            .sphere_cast64(origin, 0.25, [4., 0., 0.], 0., QueryOptions::default())
            .unwrap()
            .unwrap();
        assert!((cast.point[0] - (p[0] - 0.5)).abs() < 0.00004);
        ctx.log_info("precise rust");
    }
}

#[test]
fn precise_lua_and_rust_hits_keep_centimeters_at_seams_and_far_away() {
    let script = r#"
local Script={}
function Script:on_update()
 local p=rve.find("target"):get_world_position64()
 local origin={x=p.x-2,y=p.y,z=p.z}
 local ray={x=1,y=0,z=0}
 local hit=rve.physics.raycast64(origin,ray,4)
 assert(math.abs(hit.point.x-(p.x-0.5))<0.00004)
 assert(#rve.physics.raycast_all64(origin,ray,4,{ignore={rve.find("target")}})==0)
 assert(#rve.physics.overlap_box64(p,{x=1,y=1,z=1})==1)
 assert(#rve.physics.overlap_capsule64(p,0.1,0.4)==1)
 local cast=rve.physics.sphere_cast64(origin,0.25,{x=4,y=0,z=0},{skin=0})
 assert(math.abs(cast.point.x-(p.x-0.5))<0.00004)
 rve.log("precise lua")
end
return Script
"#;
    let module = rve_sdk::script_module! {"Probe"=>probe};
    // SAFETY: the SDK module lives for the entire test process.
    let library = unsafe { ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    for x in [
        0.01,
        -0.01,
        511.99,
        512.01,
        -512.01,
        -511.99,
        10_000_000.01,
        -10_000_000.01,
    ] {
        let text = format!("{SCENE}\n[[objects.heavy_scripts]]\nname='Probe'\n");
        let (sector, offset) = position(x).parts();
        let text=text.replace("[objects.collider]",&format!(
            "[objects.transform]\nposition_parts={{sector={sector:?},offset={offset:?}}}\n[objects.collider]"
        ));
        let mut scene = Loop::prepare(
            &text,
            &[("precise.lua", script)],
            &[],
            Some(&library),
            |world| {
                world
                    .set_exact_local_position(world.handle("parent").unwrap(), position(x + 0.01))
                    .unwrap();
            },
        );
        let mut events = scene.step();
        let requests = scene.host.drain_audio_requests();
        let [engine_scene::AudioRequest::PlayClip { params, .. }] = requests.as_slice() else {
            panic!("{events:?} {requests:?}")
        };
        let actual = params.position.unwrap().exact().unwrap();
        for (value, expected) in actual.to_meters().into_iter().zip([x, -x, x]) {
            assert!((value - expected).abs() <= 0.00002, "{value} vs {expected}");
        }
        let moved = scene
            .world
            .exact_local_position(scene.handle("parent"))
            .unwrap();
        for (delta, expected) in moved
            .relative_to(actual)
            .into_iter()
            .zip([0.01, -0.01, 0.01])
        {
            assert!((delta - expected).abs() <= 0.00004);
        }
        events.sort();
        assert_eq!(events, ["precise lua", "precise rust"], "{x}");
        assert_eq!(
            scene.world.exact_local_position(scene.handle("parent")),
            Some(position(x + 0.01))
        );
    }
}

#[test]
fn precise_contact_is_scoped_to_each_collision_even_after_a_lua_error() {
    let scene = r#"
[[assets]]
path="/pair.lua"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="a"
[objects.collider]
shape="sphere"
radius=0.1
[[objects.lite_scripts]]
path="/pair.lua"
[[objects]]
id="b"
[objects.transform]
position=[5.0,0.0,0.0]
[objects.collider]
shape="sphere"
radius=0.1
[[objects.lite_scripts]]
path="/pair.lua"
"#;
    let script = r#"
local S={}
function S:on_collision_enter()
 local p=rve.physics.contact_point64()
 assert(math.abs(p.x-10000000.01)<0.00002)
 rve.log("contact "..self.object.id)
 if self.object.id=="a" then error("stop here") end
end
function S:on_update()
 assert(rve.physics.contact_point64()==nil)
 rve.log("clear "..self.object.id)
end
return S
"#;
    let mut pair = Loop::new(scene, &[("pair.lua", script)]);
    let bodies = pair.sync.bindings();
    let event = engine_physics::PhysicsEvent::CollisionEnter {
        first: bodies[0].body,
        second: bodies[1].body,
        point: position(10_000_000.01).into(),
        normal: Vec3::Y,
    };
    pair.host.queue_physics_events([event.clone()]);
    let events = pair.step();
    for message in ["contact a", "contact b", "clear b"] {
        assert!(events.iter().any(|v| v == message), "{events:?}");
    }

    let interrupted = script.replace("error(\"stop here\")", "stop() for i=1,100000 do end");
    let mut pair = Loop::new(scene, &[("pair.lua", &interrupted)]);
    let interrupt = pair.host.interrupt_handle();
    let stop = pair
        .host
        .lua
        .create_function(move |_, ()| {
            interrupt.interrupt();
            Ok(())
        })
        .unwrap();
    pair.host.lua.globals().set("stop", stop).unwrap();
    pair.host.queue_physics_events([event]);
    let events = pair.step();
    assert!(
        events.iter().any(|v| v.contains("interrupted")),
        "{events:?}"
    );
    assert_eq!(pair.host.transaction.contact_point64, None);
}

#[test]
fn local64_remains_available_when_the_ancestor_exceeds_world_range() {
    let script = r#"
local S={}
function S:on_update()
 local p,c=rve.find("parent"),rve.find("child")
 assert(p:get_world_position64()==nil and c:get_world_position64()==nil)
 assert(c:set_local_position64({x=10000000.01,y=0,z=0}))
 assert(math.abs(c:get_local_position64().x-10000000.01)<0.00002)
 rve.log("local only")
end
return S
"#;
    let mut world = world(SCENE);
    let parent = world.handle("parent").unwrap();
    let child = world.handle("child").unwrap();
    let mut transform = *world.local_transform(parent).unwrap();
    transform.position = Vec3::splat(1e20);
    world.set_local_transform(parent, transform).unwrap();
    let mut host =
        ScriptHost::load(&world, "scene", &sources(&[("precise.lua", script)]), None).unwrap();
    host.update(&mut world, DT, ScriptTime::default());
    assert_eq!(event_messages(&mut host), ["local only"]);
    assert_eq!(world.current_exact_world_position(child), None);
    assert_eq!(
        world.exact_local_position(child),
        WorldPosition::from_meters([10_000_000.01, 0., 0.])
    );
}

#[test]
fn reparent_then_world64_observes_the_rotated_scaled_parent() {
    let script = r#"
local S={}
function S:on_update()
 local p,c=rve.find("parent"),rve.find("child")
 assert(c:set_parent(nil,false))
 assert(c:set_parent(p,false))
 assert(c:set_world_position64({x=10000000.02,y=-9999999.99,z=10000000}))
 rve.log("reparented")
end
return S
"#;
    let mut world = world(SCENE);
    let parent = world.handle("parent").unwrap();
    let child = world.handle("child").unwrap();
    let mut transform = *world.local_transform(parent).unwrap();
    transform.scale = Vec3::new(2., 0.5, 3.);
    transform.rotation_deg = Vec3::new(0., 90., 0.);
    world.set_local_transform(parent, transform).unwrap();
    world
        .set_exact_local_position(parent, position(10_000_000.01))
        .unwrap();
    let mut host =
        ScriptHost::load(&world, "scene", &sources(&[("precise.lua", script)]), None).unwrap();
    host.update(&mut world, DT, ScriptTime::default());
    assert_eq!(event_messages(&mut host), ["reparented"]);
    let actual = world
        .current_exact_world_position(child)
        .unwrap()
        .to_meters();
    // One rotated basis, local displacement below 5 cm. Its rounding contributes
    // under 1e-8 m even at scale 3. Two sector offsets cost at most 2 x 2e-5 m.
    for (a, b) in actual
        .into_iter()
        .zip([10_000_000.02, -9_999_999.99, 10_000_000.])
    {
        assert!((a - b).abs() <= 0.00004, "{actual:?}");
    }
}

#[test]
fn late_world_failure_rolls_back_commands_and_query_overrides() {
    let script = r#"
local S={}
function S:on_update()
 local ball=rve.find("ball")
 assert(ball:add_force({x=1,y=0,z=0}))
 assert(ball:set_collider({radius=1.5}))
 local center={x=5,y=0,z=0}
 assert(#rve.physics.overlap_sphere64(center,0.05)==1)
 assert(ball:set_collider_enabled(false))
 assert(#rve.physics.overlap_sphere64(center,0.05)==0)
 assert(rve.audio.play64("audio/sample.wav",{position={x=10000000.01,y=0,z=0}}))
 local p=rve.find("parent")
 local t=p:get_transform()
 t.scale={x=0,y=1,z=1}
 assert(p:set_transform(t))
 assert(rve.find("child"):set_world_position64({x=10000000.01,y=0,z=0}))
 rve.log("all staged")
end
return S
"#;
    let scene = format!(
        r#"{SCENE}
[[objects]]
id="ball"
[objects.transform]
position=[5.0,0.0,0.0]
[objects.collider]
shape="sphere"
radius=0.5
[objects.rigid_body]
kind="dynamic"
"#
    );
    let mut scene = Loop::new(&scene, &[("precise.lua", script)]);
    scene
        .host
        .update(&mut scene.world, DT, ScriptTime::default());
    let messages = event_messages(&mut scene.host);
    assert!(messages.iter().any(|m| m == "all staged"), "{messages:?}");
    assert!(scene.host.drain_physics_commands().is_empty());
    assert!(scene.host.drain_audio_requests().is_empty());
    assert_eq!(
        scene
            .world
            .local_transform(scene.handle("parent"))
            .unwrap()
            .scale,
        Vec3::ONE
    );
    assert_eq!(
        scene
            .world
            .object(scene.handle("ball"))
            .unwrap()
            .collider
            .as_ref()
            .unwrap()
            .radius,
        0.5
    );
    assert!(!scene.overlaps_sphere(Vec3::new(6., 0., 0.), 0.05));
}

#[test]
fn rust_late_world_failure_rolls_back_context_transform_pose_and_audio() {
    struct Edit(bool);
    impl Script for Edit {
        fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
            let parent = ctx.find("parent").unwrap();
            let child = ctx.find("child").unwrap();
            let point = [10_000_000.01, -10_000_000.01, 512.01];
            if !self.0 {
                self.0 = true;
                assert!(child.set_world_position(ctx, [0.; 3]));
                assert!(child.set_world_position64(ctx, point));
                return;
            }
            ctx.transform.position[0] = 42.;
            assert!(parent.set_local_position64(ctx, point));
            let mut transform = parent.transform(ctx).unwrap();
            transform.scale[0] = 0.;
            assert!(parent.set_transform(ctx, transform));
            assert!(child.set_world_position64(ctx, [3.; 3]));
            ctx.play_clip64(
                "audio/sample.wav",
                rve_sdk::ClipOptions64 {
                    position: Some(point),
                    ..Default::default()
                },
            )
            .unwrap();
            ctx.log_info("staged rust");
        }
    }
    fn make(_: &Params) -> Result<Box<dyn Script>, String> {
        Ok(Box::new(Edit(false)))
    }
    let module = rve_sdk::script_module! {"Edit"=>make};
    // SAFETY: the SDK module remains alive throughout the test.
    let library = unsafe { ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let mut world = world(&format!(
        "{SCENE}\n[[objects.heavy_scripts]]\nname='Edit'\n"
    ));
    let mut host = ScriptHost::load(
        &world,
        "scene",
        &sources(&[("precise.lua", "return {}")]),
        Some(&library),
    )
    .unwrap();
    host.update(&mut world, DT, ScriptTime::default());
    let child = world.handle("child").unwrap();
    assert_eq!(
        world.current_exact_world_position(child),
        WorldPosition::from_meters([10_000_000.01, -10_000_000.01, 512.01])
    );
    let handles = [
        child,
        world.handle("parent").unwrap(),
        world.handle("probe").unwrap(),
    ];
    let before = handles.map(|h| world.local_pose(h).unwrap());
    host.update(&mut world, DT, ScriptTime::default());
    let events = host.drain_events();
    assert!(
        events.iter().any(|e| e.message == "staged rust"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e.level == crate::ScriptEventLevel::Error),
        "{events:?}"
    );
    assert_eq!(before, handles.map(|h| world.local_pose(h).unwrap()));
    assert!(host.drain_audio_requests().is_empty());
}
