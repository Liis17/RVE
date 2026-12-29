use super::*;
use crate::ScriptTime;
use crate::abi_host::{AbiCallContext, component_tests::writable_transaction};
use crate::lite::{ActiveCall, CallDeadline, EventQueue, create_lua};
use crate::navigation::NavFailure;
use crate::perception::Noise;
use crate::transaction::characters::Request;
use engine_locomotion::{Frame, LocomotionEvent};
use engine_scene::{SceneDocument, World};
use rve_sdk::{Context, Params, Script};
use std::ptr::{null, null_mut};

fn world() -> World {
    World::from_document(
        &SceneDocument::parse(
            "scene.rvescene",
            r#"
[[objects]]
id="camera"
[objects.transform]
position=[0.0,0.0,-2.0]
[objects.camera]
[[objects]]
id="guard"
[objects.character_controller]
[objects.npc_controller]
[objects.vision]
occlusion=false
"#,
        )
        .unwrap(),
    )
    .unwrap()
}

#[test]
fn malformed_character_requests_do_not_read_buffers_or_write_outputs() {
    let world = world();
    let guard = world.handle("guard").unwrap().to_abi().unwrap();
    let camera = world.active_camera().to_abi().unwrap();
    let pending = world.reserve_object().to_abi().unwrap();
    let mut tx = writable_transaction(&world);
    let events = EventQueue::default();
    let mut call = AbiCallContext::new(guard, &mut tx, &events, "guard");
    let host = call.host(ScriptTime::default());
    let ctx = host.ctx;
    let send = host.character_command.unwrap();
    let query = host.observation.unwrap();
    let noise = host.emit_noise.unwrap();
    let mut c = RveCharacterCommand {
        kind: RVE_CMD_PATROL,
        count: 1,
        ..Default::default()
    };
    let mut out = RveObservation {
        distance: 42.,
        ..Default::default()
    };
    // SAFETY: all non-null buffers are live. Oversized counts must fail before slice construction.
    unsafe {
        assert!(!send(ctx, guard, null()));
        assert!(!send(ctx, guard, &c));
        let stop = RvePatrolStop::default();
        c.stops = &stop;
        c.count = RVE_NAV_MAX_POINTS + 1;
        assert!(!send(ctx, guard, &c));
        c.count = 1;
        assert!(!send(ctx, camera, &c));
        assert!(send(ctx, pending, &c));
        assert!(send(ctx, guard, &c));
        for kind in [u32::MAX, RVE_CMD_RUN, RVE_CMD_CROUCH, RVE_CMD_CAMERA] {
            c = RveCharacterCommand {
                kind,
                value: 2,
                ..Default::default()
            };
            assert!(!send(ctx, pending, &c));
        }
        c.kind = RVE_CMD_CHASE;
        for bad in [0, guard, u64::MAX, 1 << 32, 1 << 32 | 1] {
            c.target = bad;
            assert!(!send(ctx, guard, &c));
            assert_eq!(query(ctx, guard, bad, &mut out), RVE_CHARACTER_REJECTED);
        }
        assert_eq!(
            query(ctx, guard, camera, null_mut()),
            RVE_CHARACTER_REJECTED
        );
        assert_eq!(query(ctx, guard, camera, &mut out), RVE_CHARACTER_EMPTY);
        assert_eq!(out.distance, 42.);
        assert!(!noise(ctx, 0, null(), 1.));
        assert!(!noise(ctx, guard, &[0.; 3], 1.));
        assert!(!noise(ctx, u64::MAX, null(), 1.));
        assert!(!noise(ctx, 0, &[f32::NAN; 3], 1.));
        assert!(!noise(ctx, guard, null(), 0.));
    }
}

struct Probe;
impl Script for Probe {
    fn on_start(&mut self, ctx: &mut Context<'_>) {
        let guard = ctx.object();
        let camera = ctx.find("camera").unwrap();
        let frame = guard.character_frame(ctx).unwrap().unwrap();
        assert_eq!(frame.state, rve_sdk::MotionState::Rising);
        assert_eq!(frame.direction, Some(rve_sdk::Direction::BackLeft));
        assert_eq!(frame.velocity, rve_sdk::Vec3::Y);
        let sight = guard.observation(ctx, camera).unwrap().unwrap();
        assert!(sight.visible);
        assert_eq!(sight.distance, 2.);
        assert_eq!(
            guard.npc_status(ctx),
            Ok(Some(rve_sdk::NpcStatus::Finished(
                rve_sdk::NpcResult::Failed(rve_sdk::navigation::NavError::Unavailable)
            )))
        );
        let events = guard.character_events(ctx).unwrap();
        assert_eq!(
            events,
            [
                rve_sdk::CharacterEvent::Motion {
                    event: rve_sdk::MotionEvent::Jump,
                    noise: 2.
                },
                rve_sdk::CharacterEvent::Navigation(rve_sdk::NpcResult::PatrolStop(1)),
                rve_sdk::CharacterEvent::Perception(rve_sdk::PerceptionEvent::Heard {
                    source: Some(camera),
                    position: rve_sdk::Vec3::X,
                    radius: 3.,
                    kind: rve_sdk::NoiseKind::Custom,
                    strength: 0.5
                }),
            ]
        );
        guard
            .patrol(
                ctx,
                &[rve_sdk::PatrolStop {
                    point: rve_sdk::Vec3::Z,
                    wait: 1.5,
                }],
            )
            .unwrap();
        guard.watch(ctx, camera).unwrap();
        ctx.emit_noise(rve_sdk::Vec3::X, 4.).unwrap();
    }
}

fn probe(_: &Params) -> Result<Box<dyn Script>, String> {
    Ok(Box::new(Probe))
}

#[test]
fn lua_and_rust_read_the_same_character_snapshot_and_stage_the_same_commands() {
    let mut world = world();
    let guard = world.handle("guard").unwrap();
    let camera = world.active_camera();
    let mut tx = writable_transaction(&world);
    assert!(tx.characters.perception.watch(guard, camera));
    tx.characters
        .perception
        .tick(&world, &Default::default(), 0.1, |_| (Vec3::ZERO, 0.));
    tx.characters.frames.insert(
        guard,
        Frame {
            state: MotionState::Rising,
            grounded: false,
            yaw_deg: 90.,
            crouch: 0.,
            compression: 0.,
            velocity: Vec3::Y,
            local_velocity: Vec3::Y,
            local_displacement: Vec3::ZERO,
            direction: Some(Direction::BackLeft),
            phase: 0.,
            rate: 0.,
            run_weight: 0.,
            events: vec![],
        },
    );
    tx.characters.statuses.insert(
        guard,
        NpcStatus::Finished(NpcResult::Failed(NavFailure::Unavailable)),
    );
    tx.characters.events.insert(
        guard,
        vec![
            CharacterEvent::Motion(LocomotionEvent {
                kind: EventKind::Jump,
                noise: 2.,
            }),
            CharacterEvent::Navigation(NpcResult::PatrolStop(1)),
            CharacterEvent::Perception(PerceptionEvent::Heard {
                listener: guard,
                noise: Noise {
                    source: Some(camera),
                    position: glam::DVec3::X,
                    radius: 3.,
                    kind: NoiseKind::Custom,
                },
                strength: 0.5,
            }),
        ],
    );
    let events = EventQueue::default();
    let active = ActiveCall::default();
    let state = create_lua(
        events.clone(),
        Default::default(),
        active.clone(),
        Default::default(),
        Default::default(),
        Default::default(),
        CallDeadline::new(None, Default::default()),
        Default::default(),
    )
    .unwrap();
    active.set(&mut tx);
    state
        .lua
        .load(
            r#"
        local g,c = rve.find("guard"), rve.find("camera")
        assert(not pcall(g.run,g,1))
        assert(not pcall(g.character_jump,g,true))
        assert(not pcall(g.character_move,g,0,0,"1"))
        assert(not pcall(g.patrol,g,{}))
        assert(not pcall(g.patrol,g,{{x=0,y=0,z=1,wait=-1}}))
        assert(not pcall(g.patrol,g,{[2]={x=0,y=0,z=1}}))
        assert(not pcall(g.patrol,g,{{x=0,y=0,z=1,extra=1}}))
        assert(not pcall(g.set_face,g,{blink=1.1}))
        assert(not pcall(g.set_camera_mode,g,"first_person"))
        assert(not pcall(g.chase,g,{}))
        assert(not pcall(g.watch,g,g))
        assert(not pcall(rve.emit_noise,0,0,0,0/0))
        assert(not pcall(c.go_to,c,1,2,3))
        local f = g:character_frame()
        assert(f.state=="rising" and f.direction=="back_left" and f.velocity.y==1)
        local sight = g:observation(c)
        assert(sight.visible and sight.distance==2 and sight.effective_range>=2)
        local s = g:npc_status()
        assert(s.state=="finished" and s.result=="failed" and s.reason=="unavailable")
        local e = g:character_events()
        assert(#e==3 and e[1].kind=="motion" and e[1].event=="jump" and e[1].noise==2)
        assert(e[2].event=="patrol_stop" and e[2].index==2)
        assert(e[3].source.id=="camera" and e[3].noise_kind=="custom" and e[3].strength==0.5)
        assert(g:patrol({{x=0,y=0,z=1,wait=1.5}}))
        assert(g:watch(c))
        assert(rve.emit_noise(1,0,0,4))
    "#,
        )
        .exec()
        .unwrap();
    active.set(null_mut());

    let mut call = AbiCallContext::new(guard.to_abi().unwrap(), &mut tx, &events, "guard");
    let host = call.host(ScriptTime::default());
    let module = rve_sdk::script_module! {"Probe"=>probe};
    let params = RveParams {
        entries: null(),
        len: 0,
    };
    let mut instance = null_mut();
    // SAFETY: the module owns a static descriptor. The call context lives until drop.
    unsafe {
        let script = &*module.scripts;
        assert_eq!(
            (script.create)(&host, &params, &mut instance),
            RveStatus::Ok
        );
        let status = (script.start)(instance, &host);
        assert_eq!((script.drop)(instance), RveStatus::Ok);
        call.callback_result(status).unwrap();
    }
    tx.commit(
        &mut world,
        &mut vec![],
        &mut 0,
        &events,
        &mut vec![],
        &mut vec![],
        &mut vec![],
        &mut vec![],
        &mut vec![],
    )
    .unwrap();
    assert_eq!(tx.characters.queue.len(), 6);
    for batch in tx.characters.queue.as_chunks::<3>().0 {
        let [
            Request::Command(h, CharacterCommand::Navigate(NpcCommand::Patrol(stops))),
            Request::Command(observer, CharacterCommand::Watch(target)),
            Request::Noise(noise),
        ] = batch
        else {
            panic!("unexpected character request order")
        };
        assert_eq!((*h, *observer, *target), (guard, guard, camera));
        assert_eq!(
            stops,
            &[PatrolStop {
                point: Vec3::Z,
                wait: 1.5
            }]
        );
        assert_eq!(
            (noise.position, noise.radius, noise.source),
            (glam::DVec3::X, 4., None)
        );
    }
}
