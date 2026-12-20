use super::{sources, world};
use crate::{ScriptHost, ScriptLibrary, ScriptTime};
use engine_physics::{PhysicsSceneDesc, PhysicsSceneSync, ShapeCache, StepDriver};
use engine_scene::World;
use engine_terrain::{ChunkCoord, Terrain, TerrainDesc, TerrainLayer};
use glam::Vec3;
use rve_sdk::{Context, Params, QueryOptions, Script};

fn fixture(script: &str) -> (World, StepDriver, PhysicsSceneSync) {
    let world = world(&format!(
        "[[assets]]\npath='/ground.rveterrain'\n[[assets]]\npath='/probe.lua'\n[[objects]]\nid='camera'\n[objects.camera]\n[[objects]]\nid='ground'\nstatic=true\n[objects.terrain]\nterrain='/ground.rveterrain'\n{script}"
    ));
    let mut descriptor = TerrainDesc::new(vec![TerrainLayer::new(0, "Ground", "/ground.png")]);
    descriptor.chunks = vec![ChunkCoord::new(0, 0), ChunkCoord::new(1, 0)];
    let terrain = Terrain::new(descriptor).unwrap();
    let mut cache = ShapeCache::default();
    cache.insert_terrain("ground.rveterrain", &terrain).unwrap();
    let (driver, sync) = PhysicsSceneDesc::from_world(&world, &[], Vec3::ZERO, 60, 8)
        .unwrap()
        .build_with_terrains(&world, &mut cache)
        .unwrap();
    (world, driver, sync)
}

#[test]
fn terrain_lua_queries_return_owner_and_ignore_all_chunks_without_exposing_bodies() {
    let (mut world, driver, sync) = fixture("[[objects.lite_scripts]]\npath='/probe.lua'\n");
    let script = r#"
local Probe = {}
function Probe:on_update()
    local ground = rve.find("ground")
    assert(ground:get_collider() == nil)
    assert(ground:get_rigid_body() == nil)
    assert(not pcall(function() ground:set_collider({}) end))
    assert(not pcall(function() ground:set_velocity({x=1,y=0,z=0}) end))
    for _, x in ipairs({10, 300}) do
        local origin = {x=x,y=2,z=10}
        local down = {x=0,y=-1,z=0}
        local hit = rve.physics.raycast(origin,down,4)
        assert(hit and hit.object.id == "ground")
        assert(rve.physics.raycast(origin,down,4,{ignore=ground}) == nil)
        local hits = rve.physics.raycast_all(origin,down,4,{})
        assert(#hits == 1 and hits[1].object.id == "ground")
        assert(#rve.physics.raycast_all(origin,down,4,{ignore={ground}}) == 0)
        local hit = rve.physics.sphere_cast(origin,0.2,{x=0,y=-4,z=0},{})
        assert(hit and hit.object.id == "ground")
        assert(rve.physics.sphere_cast(origin,0.2,{x=0,y=-4,z=0},{ignore=ground}) == nil)
    end
    local overlap = rve.physics.overlap_sphere({x=256,y=0.1,z=10},0.5,{})
    assert(#overlap == 2)
    for _, object in ipairs(overlap) do assert(object.id == "ground") end
    assert(#rve.physics.overlap_sphere({x=256,y=0.1,z=10},0.5,{ignore=ground}) == 0)
    rve.log("terrain Lua query checks passed")
end
return Probe
"#;
    let mut host =
        ScriptHost::load(&world, "scene", &sources(&[("probe.lua", script)]), None).unwrap();
    host.set_physics_snapshot_with_sync(driver.world().query_snapshot().unwrap(), &sync);
    host.update(&mut world, 1.0 / 60.0, ScriptTime::default());
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|event| event.message == "terrain Lua query checks passed"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| event.level != crate::ScriptEventLevel::Error),
        "{events:?}"
    );
    assert!(host.drain_physics_commands().is_empty());
}

struct TerrainProbe;
fn probe_factory(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(TerrainProbe))
}
impl Script for TerrainProbe {
    fn on_update(&mut self, ctx: &mut Context<'_>, _: f32) {
        let ground = ctx.find("ground").unwrap();
        let ignored = [ground];
        let options = QueryOptions {
            ignore: &ignored,
            ..QueryOptions::default()
        };
        for x in [10.0, 300.0] {
            let origin = [x, 2.0, 10.0];
            let hit = ctx
                .physics()
                .raycast(origin, [0., -1., 0.], 4.)
                .unwrap()
                .unwrap();
            assert_eq!(hit.object.id(ctx).as_deref(), Some("ground"));
            assert!(
                ctx.physics()
                    .raycast_with_options(origin, [0., -1., 0.], 4., false, Some(ground))
                    .unwrap()
                    .is_none()
            );
            let hits = ctx
                .physics()
                .raycast_all(origin, [0., -1., 0.], 4., QueryOptions::default())
                .unwrap();
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].object.id(ctx).as_deref(), Some("ground"));
            assert!(
                ctx.physics()
                    .raycast_all(origin, [0., -1., 0.], 4., options)
                    .unwrap()
                    .is_empty()
            );
            let hit = ctx
                .physics()
                .sphere_cast(origin, 0.2, [0., -4., 0.], 0.02, QueryOptions::default())
                .unwrap()
                .unwrap();
            assert_eq!(hit.object.id(ctx).as_deref(), Some("ground"));
            assert!(
                ctx.physics()
                    .sphere_cast(origin, 0.2, [0., -4., 0.], 0.02, options)
                    .unwrap()
                    .is_none()
            );
        }
        let overlaps = ctx
            .physics()
            .overlap_sphere([256., 0.1, 10.], 0.5, QueryOptions::default())
            .unwrap();
        assert_eq!(overlaps.len(), 2);
        for object in overlaps {
            assert_eq!(object.id(ctx).as_deref(), Some("ground"));
        }
        assert!(
            ctx.physics()
                .overlap_sphere([256., 0.1, 10.], 0.5, options)
                .unwrap()
                .is_empty()
        );
        ctx.log_info("terrain Rust query checks passed");
    }
}

#[test]
fn terrain_rust_abi_queries_return_owner_and_ignore_all_chunks() {
    let (mut world, driver, sync) = fixture("[[objects.heavy_scripts]]\nname='TerrainProbe'\n");
    let module = rve_sdk::script_module! { "TerrainProbe" => probe_factory };
    // SAFETY: the SDK macro returns an immutable process-lifetime module table.
    let library = unsafe { ScriptLibrary::from_module(std::ptr::from_ref(module)) }.unwrap();
    let mut host = ScriptHost::load(&world, "scene", &sources(&[]), Some(&library)).unwrap();
    host.set_physics_snapshot_with_sync(driver.world().query_snapshot().unwrap(), &sync);
    host.update(&mut world, 1. / 60., ScriptTime::default());
    let events = host.drain_events();
    assert!(
        events
            .iter()
            .any(|event| event.message == "terrain Rust query checks passed"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .all(|event| event.level != crate::ScriptEventLevel::Error),
        "{events:?}"
    );
    assert!(host.drain_physics_commands().is_empty());
}

#[test]
fn terrain_snapshot_replacement_clears_ownership_and_keeps_command_bindings_empty() {
    let (world, driver, sync) = fixture("");
    let ground = world.handle("ground").unwrap();
    let body = sync.terrain_bindings()[&ground][0].1;
    let snapshot = driver.world().query_snapshot().unwrap();
    let mut host = ScriptHost::load(&world, "scene", &sources(&[]), None).unwrap();
    host.set_physics_snapshot_with_sync(snapshot.clone(), &sync);
    {
        let state = host.physics.borrow();
        assert_eq!(state.object(body), Some(ground));
        assert_eq!(state.bodies_for_object(ground).count(), 2);
        assert!(state.optional_binding(ground).is_none());
        assert!(state.binding(ground).is_err());
    }
    host.set_physics_snapshot(snapshot, &[]);
    let state = host.physics.borrow();
    assert_eq!(state.object(body), None);
    assert_eq!(state.bodies_for_object(ground).count(), 0);
}

#[test]
fn terrain_overlap_geometry_at_chunk_seam_without_script_host() {
    let (_, driver, _) = fixture("");
    let snapshot = driver.world().query_snapshot().unwrap();
    let result = snapshot.overlap(
        &engine_physics::Shape::sphere(0.5).unwrap(),
        engine_physics::Pose::new(Vec3::new(256.0, 0.1, 10.0), glam::Quat::IDENTITY).unwrap(),
        engine_physics::QueryFilter::default(),
        engine_physics::QueryOverrides::default(),
    );
    assert!(result.is_ok(), "direct terrain overlap: {result:?}");
    assert_eq!(result.unwrap().len(), 2);
}
