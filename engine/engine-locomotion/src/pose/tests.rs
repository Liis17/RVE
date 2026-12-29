use super::*;

fn frame(velocity: Vec3) -> Frame {
    Frame {
        state: MotionState::Grounded,
        grounded: true,
        yaw_deg: 0.0,
        crouch: 0.0,
        compression: 0.0,
        velocity,
        local_displacement: velocity / 60.0,
        local_velocity: velocity,
        direction: None,
        phase: 0.0,
        rate: velocity.with_y(0.0).length() / 2.1,
        run_weight: ((velocity.with_y(0.0).length() - 2.325) / (4.83 - 2.325)).clamp(0.0, 1.0),
        events: vec![],
    }
}

fn input<'a>(profile: &'a CharacterProfile, frame: &'a Frame) -> PoseInput<'a> {
    PoseInput {
        profile,
        model: ObjectHandle::from_abi(1).unwrap(),
        frame,
        origin: Vec3::ZERO,
        look: Vec3::ZERO,
        face: Face::default(),
        matched: None,
        dt: 1.0 / 60.0,
    }
}

fn floor(origin: Vec3, delta: Vec3) -> Option<(Vec3, Vec3)> {
    (delta.y < 0.0 && origin.y >= 0.0 && origin.y + delta.y <= 0.0)
        .then_some((origin.with_y(0.0), Vec3::Y))
}

fn wall(origin: Vec3, delta: Vec3) -> Option<(Vec3, Vec3)> {
    // Стена слева от Мики при yaw 0 и смещении модели 180°.
    if origin.x > -0.55 && origin.x + delta.x <= -0.55 {
        Some((origin + delta * ((-0.55 - origin.x) / delta.x), Vec3::X))
    } else {
        floor(origin, delta)
    }
}

#[test]
fn each_octant_keeps_measured_direction_and_one_animator() {
    let p = CharacterProfile {
        motion: "move".into(),
        ..Default::default()
    };
    let mut pose = Pose::default();
    let mut requests = vec![];
    for (crouch, speed) in [(0.0, 2.325), (0.0, 4.83), (1.0, 0.83)] {
        for i in 0..8 {
            let (x, z) = (i as f32 * TAU / 8.0).sin_cos();
            let mut f = frame(speed * Vec3::new(x, 0.2, -z));
            f.crouch = crouch;
            let mut tick = vec![];
            pose.update(input(&p, &f), floor, &mut tick);
            assert!(
                tick.iter()
                    .any(|r| matches!(r,AnimationRequest::MatchGoal{velocity,tag,..}
                if Vec3::from(*velocity).distance(speed*Vec3::new(-x,0.0,z))<1e-5
                    && tag==if crouch>0.0 {"crouch"} else {"stand"}))
            );
            assert!(tick.len() <= 25);
            requests.extend(tick);
        }
    }
    assert_eq!(
        requests
            .iter()
            .filter(|r| matches!(r,AnimationRequest::Play{motion,..} if motion=="move"))
            .count(),
        1
    );
    let stopped = frame(Vec3::ZERO);
    requests.clear();
    pose.update(input(&p, &stopped), floor, &mut requests);
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::MatchGoal{velocity,tag,..} if *velocity==[0.0;3] && tag=="stand")));
    assert!(requests.iter().any(
        |r| matches!(r,AnimationRequest::SetMatchingSpeed{speed,..} if *speed>0.0 && *speed<1.0)
    ));
}

#[test]
fn cycle_wraps_once_and_discards_unrelated_snapshot() {
    let p = CharacterProfile::default();
    let mut f = frame(Vec3::NEG_Z * 2.1);
    f.phase = 0.32;
    for (clip, expected) in [
        ("walk_fr", 0.01),
        ("run_l", 0.01),
        ("crouch_b", 0.32),
        ("low", 0.32),
        ("fall", 0.32),
        ("walk_bad", 0.32),
    ] {
        let matched = AnimationMatch {
            motion: p.motion.clone(),
            clip: clip.into(),
            time: 0.99,
        };
        let i = PoseInput {
            matched: Some(&matched),
            dt: 0.02,
            ..input(&p, &f)
        };
        assert!((cycle_phase(i) - expected).abs() < 1e-5);
    }
}

#[test]
fn support_is_in_world_space_across_frame_rates_and_releases_at_edge() {
    let p = CharacterProfile::default();
    for fps in [30, 60, 144] {
        let mut pose = Pose::default();
        let mut f = frame(Vec3::NEG_Z * 2.1);
        let mut requests = vec![];
        let dt = 1.0 / fps as f32;
        let mut plant = None;
        for n in 0..=fps / 3 {
            f.phase = n as f32 * dt;
            f.local_displacement = f.velocity * dt;
            let origin = Vec3::new(7.0, 0.0, 2.0) + f.velocity * f.phase;
            let i = PoseInput {
                origin,
                dt,
                ..input(&p, &f)
            };
            let dy = pose.update(i, floor, &mut requests);
            let foot = pose.corrections.feet[0];
            let world = origin + Vec3::Y * dy + Quat::from_rotation_y(PI) * foot.target;
            assert_eq!(foot.weight, 1.0);
            assert!((world.y - 0.10).abs() < 1e-5);
            assert!(world.distance(*plant.get_or_insert(world)) < 1e-5);
            requests.clear();
        }
        pose.update(input(&p, &f), |_, _| None, &mut requests);
        assert!(requests.iter().any(|r|matches!(r,AnimationRequest::FootIk{name,weight,..} if name=="Foot.L" && *weight==0.0)));
    }
}

#[test]
fn measured_legs_lift_on_a_short_run_without_changing_legacy_gait() {
    let peak = |profile: CharacterProfile, run_weight| {
        let mut pose = Pose::default();
        let mut f = frame(Vec3::NEG_Z * 2.1);
        f.run_weight = run_weight;
        f.rate = 1.0;
        let mut peak = 0.0f32;
        for n in 0..120 {
            f.phase = (n as f32 / 60.0).fract();
            let i = PoseInput {
                origin: f.velocity * (n as f32 / 60.0),
                ..input(&profile, &f)
            };
            let dy = pose.update(i, floor, &mut Vec::new());
            peak = peak.max(dy + pose.corrections.feet[0].target.y);
        }
        peak
    };
    let legacy = peak(CharacterProfile::default(), 0.0);
    assert_eq!(peak(CharacterProfile::default(), 1.0), legacy);
    let measured = CharacterProfile {
        leg: Some(engine_scene::LegDimensions {
            hip_height: 0.804,
            ankle_height: 0.10,
            length: 0.726,
        }),
        ..Default::default()
    };
    let sprint = peak(measured, 1.0);
    assert!((legacy - 0.155).abs() < 0.002, "{legacy}");
    assert!((sprint - 0.285).abs() < 0.002, "{sprint}");
}

#[test]
fn moving_the_query_origin_keeps_stance_and_swing_in_world_space() {
    let profile = CharacterProfile::default();
    let mut fixed = Pose::default();
    let mut moving = Pose::default();
    let mut f = frame(Vec3::NEG_Z * 2.1);
    let mut requests = vec![];
    for tick in 0..90 {
        f.phase = (tick as f32 / 60.0).fract();
        if tick != 0 {
            moving.rebase(-f.local_displacement);
        }
        let i = input(&profile, &f);
        let origin = f.local_displacement * tick as f32;
        fixed.update(PoseInput { origin, ..i }, floor, &mut requests);
        moving.update(i, floor, &mut requests);
        for (a, b) in fixed.corrections.feet.iter().zip(&moving.corrections.feet) {
            assert!((a.weight - b.weight).abs() < 1e-5);
            assert!(a.target.distance(b.target) < 1e-5, "tick {tick}");
        }
        requests.clear();
    }
}

#[test]
fn starting_and_running_from_idle_does_not_teleport_either_foot() {
    let p = CharacterProfile::default();
    for fps in [30, 60, 144] {
        let mut pose = Pose::default();
        let mut requests = vec![];
        let dt = 1.0 / fps as f32;
        let mut previous = [Vec3::ZERO; 2];
        let mut lifted = [false; 2];
        for n in 0..=fps * 2 {
            let mut f = frame(if n == 0 {
                Vec3::ZERO
            } else {
                Vec3::NEG_Z * 4.83
            });
            f.rate = f.velocity.length() / 3.3;
            f.phase = (n as f32 * dt * f.rate).fract();
            let origin = f.velocity * (n as f32 * dt);
            requests.clear();
            let dy = pose.update(
                PoseInput {
                    origin,
                    dt,
                    ..input(&p, &f)
                },
                floor,
                &mut requests,
            );
            for (i, foot) in pose.corrections.feet.iter().enumerate() {
                let world = origin + Vec3::Y * dy + Quat::from_rotation_y(PI) * foot.target;
                assert_eq!(foot.weight, 1.0);
                assert!(foot.target.z.abs() < 0.70);
                if n > 0 {
                    assert!(world.distance(previous[i]) < 14.0 * dt);
                }
                lifted[i] |= world.y > 0.25;
                previous[i] = world;
            }
        }
        assert_eq!(lifted, [true; 2]);
    }
}

#[test]
fn turning_in_place_across_zero_keeps_one_foot_planted() {
    let p = CharacterProfile::default();
    let mut pose = Pose::default();
    let mut f = frame(Vec3::ZERO);
    let mut requests = vec![];
    for n in 0..45 {
        f.yaw_deg = (359.0 + (n as f32 * 3.0).min(45.0)) % 360.0;
        requests.clear();
        let dy = pose.update(input(&p, &f), floor, &mut requests);
        let c = &pose.corrections;
        assert!(
            c.feet
                .iter()
                .any(|ik| (ik.target.y + dy - 0.10).abs() < 1e-5)
        );
        if n == 1 {
            assert!(c.head.y > 0.0 && c.head.y < 0.03);
            assert!(c.hair[0].length() < 0.01);
        }
    }
    assert!(pose.corrections.feet.iter().all(|ik| ik.yaw.abs() < 0.01));
}

#[test]
fn probes_toe_on_step_and_rejects_vertical_faces() {
    let p = CharacterProfile::default();
    let f = frame(Vec3::ZERO);
    let mut pose = Pose::default();
    let dy = pose.update(
        input(&p, &f),
        |o, d| {
            if d.y >= 0.0 {
                return None;
            }
            if o.x > 0.0 {
                return Some((o, Vec3::X));
            }
            Some((o.with_y(if o.z < -0.13 { 0.18 } else { 0.0 }), Vec3::Y))
        },
        &mut vec![],
    );
    assert!((pose.corrections.feet[0].target.y + dy - 0.28).abs() < 1e-5);
    assert_eq!(pose.corrections.feet[1], Ik::default());
}

#[test]
fn proportional_rig_scales_reach_without_scaling_world_origin_or_time() {
    let origin = Vec3::new(12.0, 3.0, -4.0);
    for scale in [1.0, 0.5, 1.5] {
        let p = CharacterProfile {
            rig_height: 1.713 * scale,
            ..Default::default()
        };
        let mut pose = Pose::default();
        let mut f = frame(Vec3::NEG_Z * 2.1 * scale);
        f.rate = 1.0;
        let mut requests = vec![];
        for n in 0..=12 {
            f.phase = n as f32 / 60.0;
            let base = origin + f.velocity * f.phase;
            let dy = pose.update(
                PoseInput {
                    origin: base,
                    ..input(&p, &f)
                },
                |start, delta| {
                    if delta.y < 0.0 {
                        assert!((delta.y + 0.76 * scale).abs() < 1e-5);
                    }
                    wall((start - origin) / scale, delta / scale)
                        .map(|(point, normal)| (origin + point * scale, normal))
                },
                &mut requests,
            );
            let foot = pose.corrections.feet[0];
            let plant = base + Vec3::Y * dy + Quat::from_rotation_y(PI) * foot.target;
            assert!(plant.distance(origin + Vec3::new(-0.11, 0.10, -0.4) * scale) < 1e-5);
            let hand = pose.corrections.hands[0];
            assert!((hand.target.x - 0.521 * scale).abs() < 1e-5);
            assert!((hand.target.y - 1.135 * scale).abs() < 1e-5);
            if n == 4 {
                assert!((hand.weight - 0.5).abs() < 1e-5);
            }
        }
        f.compression = 0.8;
        f.state = MotionState::HeavyLanding;
        let dy = pose.update(input(&p, &f), floor, &mut requests);
        assert!((dy + 0.144 * scale).abs() < 1e-5);
    }
}

#[test]
fn changing_brace_clears_old_layer_and_disabling_it_preserves_hand_ik() {
    let mut pose = Pose::default();
    let mut p = CharacterProfile {
        brace: "wall_touch".into(),
        ..Default::default()
    };
    let f = frame(Vec3::ZERO);
    let mut requests = vec![];
    pose.update(input(&p, &f), wall, &mut requests);
    assert!(requests.iter().any(|r| matches!(r,
        AnimationRequest::SetWeight { motion, weight, .. } if motion == "wall_touch" && *weight > 0.0
    )));
    requests.clear();
    p.brace.clear();
    pose.update(input(&p, &f), wall, &mut requests);
    let weights: Vec<_> = requests
        .iter()
        .filter_map(|r| match r {
            AnimationRequest::SetWeight { motion, weight, .. } => Some((motion.as_str(), *weight)),
            _ => None,
        })
        .collect();
    assert_eq!(weights, [("wall_touch", 0.0), ("locomotion", 0.0)]);
    requests.clear();
    pose.update(input(&p, &f), wall, &mut requests);
    assert!(pose.corrections.hands[0].weight > 0.0);
    assert!(pose.corrections.palms[0].length() > 0.0);
    pose.clear(&mut requests);
    assert!(requests.iter().all(|r| !matches!(r,
        AnimationRequest::SetWeight { motion, .. } if motion != "locomotion"
    )));
}

#[test]
fn nearest_hand_braces_then_air_removes_all_ik_and_landing_compresses() {
    let p = CharacterProfile::default();
    let mut pose = Pose::default();
    let mut f = frame(Vec3::ZERO);
    let mut requests = vec![];
    for _ in 0..15 {
        pose.update(input(&p, &f), wall, &mut requests);
    }
    assert!(pose.corrections.hands[0].target.x > 0.5);
    assert_eq!(pose.corrections.hands[1], Ik::default());
    assert!(pose.corrections.palms[0].length() > 1.0);
    assert!(pose.corrections.brace > 0.0);
    requests.clear();
    f = frame(Vec3::Y * 3.0);
    f.grounded = false;
    f.state = MotionState::Rising;
    let dy = pose.update(
        input(&p, &f),
        |_, _| panic!("air must not probe"),
        &mut requests,
    );
    assert_eq!(dy, 0.0);
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::MatchGoal{tag,velocity,..} if tag=="air" && velocity[1]==3.0)));
    assert_eq!(
        requests
            .iter()
            .filter(|r| matches!(r,AnimationRequest::FootIk{weight,..} if *weight==0.0))
            .count(),
        3
    );
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::SetWeight{motion,weight,..} if motion=="brace" && *weight==0.0)));
    f = frame(Vec3::ZERO);
    f.state = MotionState::LightLanding;
    f.compression = 0.43;
    let light = pose.update(input(&p, &f), floor, &mut requests);
    f.state = MotionState::HeavyLanding;
    f.compression = 0.8;
    let heavy = pose.update(input(&p, &f), floor, &mut requests);
    assert!(heavy < light && light < 0.0);
    assert!((pose.corrections.feet[0].target.y + heavy - 0.1).abs() < 1e-5);
}

#[test]
fn expressions_are_head_local_mirrored_bounded_and_cleared() {
    let p = CharacterProfile::default();
    let f = frame(Vec3::ZERO);
    let mut pose = Pose::default();
    let mut requests = vec![];
    let mut i = input(&p, &f);
    i.look = Vec3::new(-1.0, -1.0, 0.0);
    i.face = Face {
        blink: 0.0,
        brow: 2.0,
        anger: 1.0,
        smile: 1.0,
        jaw: 1.2,
    };
    pose.update(i, floor, &mut requests);
    for (name, value) in [
        ("Brow.L", [0.08, 0.0, 0.16]),
        ("Brow.R", [0.08, 0.0, -0.16]),
        ("Smile.R", [-0.1, 0.0, 0.0]),
        ("Jaw", [0.12, 0.0, 0.0]),
    ] {
        assert!(requests.iter().any(|r|matches!(r,AnimationRequest::LocalBoneOffset{name:n,offset,..} if n==name && *offset==value)));
    }
    assert!(pose.corrections.gaze.x > 0.0 && pose.corrections.gaze.y > 0.0);
    i.face.blink = 1.0;
    i.face.smile = -1.0;
    requests.clear();
    pose.update(i, floor, &mut requests);
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::LocalBoneOffset{name,offset,..} if name=="Gaze.L" && *offset==[0.0;3])));
    assert_eq!(pose.corrections.smile.x, 0.07);
    assert_eq!(pose.corrections.blink.x, 0.2);
    requests.clear();
    pose.clear(&mut requests);
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::LocalBoneOffset{name,offset,..} if name=="Blink.R" && *offset==[0.0;3])));
    assert!(requests.iter().any(|r|matches!(r,AnimationRequest::SetWeight{motion,weight,..} if motion==&p.motion && *weight==0.0)));
    requests.clear();
    pose.clear(&mut requests);
    assert!(requests.is_empty());
}

#[test]
fn blink_is_staggered_and_inertia_settles_at_different_rates() {
    let p = CharacterProfile::default();
    for fps in [30, 60, 144] {
        let mut a = Pose::default();
        let mut b = Pose::default();
        let mut requests = vec![];
        let mut first = [None; 2];
        for n in 0..fps * 6 {
            let f = if n > 0 && n < fps {
                frame(Vec3::new(1.0, 0.0, -4.0))
            } else {
                frame(Vec3::ZERO)
            };
            for (index, pose) in [&mut a, &mut b].into_iter().enumerate() {
                let i = PoseInput {
                    model: ObjectHandle::from_abi(index as u64 + 1).unwrap(),
                    dt: 1.0 / fps as f32,
                    ..input(&p, &f)
                };
                requests.clear();
                pose.update(i, floor, &mut requests);
                let c = &pose.corrections;
                if c.blink.x > 0.16 {
                    first[index].get_or_insert(n);
                }
                if n == fps / 2 {
                    assert!((c.hair[0].x - 0.112).abs() < 0.01);
                    assert!((c.hair[1].x - 0.093).abs() < 0.015);
                    assert!((c.hem.x - 0.036).abs() < 0.005);
                }
                if n > fps * 3 {
                    assert!(c.hair[0].length() + c.hair[1].length() + c.hem.length() < 1e-4);
                }
            }
        }
        assert!(first.iter().all(Option::is_some));
        assert_ne!(first[0], first[1]);
    }
}

#[test]
fn replacement_ankle_rests_at_measured_height_and_springs_settle() {
    let mut profile = CharacterProfile {
        leg: Some(engine_scene::LegDimensions {
            hip_height: 0.877,
            ankle_height: 0.082,
            length: 0.800,
        }),
        springs: vec![engine_scene::BoneSpring {
            bone: "Hem_02".into(),
            frequency_hz: 2.6,
            gain: 0.5,
            limit_deg: 1.5,
        }],
        ..Default::default()
    };
    let mut pose = Pose::default();
    let mut requests = vec![];
    let idle = frame(Vec3::ZERO);
    let walking = frame(Vec3::NEG_Z * 4.5);
    let dy = pose.update(input(&profile, &idle), floor, &mut requests);
    for foot in pose.corrections.feet {
        assert!((foot.target.y + dy - 0.082).abs() < 1.0e-4);
    }
    let spring = |r: &AnimationRequest| matches!(r, AnimationRequest::BoneOffset { name, .. } if name=="Hem_02");
    assert!(!requests.iter().any(spring));
    pose.update(input(&profile, &walking), floor, &mut requests);
    assert!(requests.iter().any(spring));
    for _ in 0..150 {
        requests.clear();
        pose.update(input(&profile, &idle), floor, &mut requests);
        assert!(pose.secondary[0].angle.length() <= 1.501f32.to_radians());
    }
    assert!(!requests.iter().any(spring));
    assert_eq!(pose.secondary[0].angle, Vec3::ZERO);
    pose.update(input(&profile, &walking), floor, &mut requests);
    requests.clear();
    profile.springs.clear();
    pose.update(input(&profile, &idle), floor, &mut requests);
    assert!(requests.iter().any(|r| matches!(r,AnimationRequest::BoneOffset {name, offset,..} if name=="Hem_02" && *offset == [0.0;3])));
    assert!(pose.secondary.is_empty());
}
