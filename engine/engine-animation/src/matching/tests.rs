use super::{MatchClip, MatchDatabase, MatchGoal, MatchSettings, MatchState};
use crate::animator::{Animator, AnimatorError, Motion, MotionSource, PlayOptions};
use crate::clip::Clip;
use crate::pose::Pose;
use crate::skeleton::Skeleton;
use engine_assets::{
    ModelAnimation, ModelInheritMode, ModelKey, ModelNode, ModelSkeleton, ModelTrack,
    ModelTransform,
};
use glam::Vec3;
use std::sync::Arc;

const STILL: usize = 0;
const SWING: usize = 1;
const JUMP: usize = 2;

fn node(name: &str, parent: Option<usize>) -> ModelNode {
    ModelNode {
        name: name.to_owned(),
        parent,
        inherit_mode: ModelInheritMode::Normal,
        inherit_scale_node: None,
        rest: ModelTransform {
            translation: [0.0; 3],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0; 3],
        },
    }
}

/// Корень и стопа; признаки берутся со стопы.
fn skeleton() -> Skeleton {
    Skeleton::from_model(&ModelSkeleton {
        nodes: vec![node("root", None), node("foot", Some(0))],
        joints: Vec::new(),
    })
}

fn clip(name: &str, duration: f32, keys: &[(f32, [f32; 3])]) -> Clip {
    let animation = ModelAnimation {
        name: name.to_owned(),
        duration,
        tracks: vec![ModelTrack {
            node: "foot".to_owned(),
            translation: keys
                .iter()
                .map(|&(time, value)| ModelKey { time, value })
                .collect(),
            rotation: Vec::new(),
            scale: Vec::new(),
        }],
        markers: Vec::new(),
        file_marker_warnings: Vec::new(),
        marker_warnings: Vec::new(),
    };
    Clip::bind(&animation, &skeleton())
}

/// `still` стоит на месте, `swing` водит стопу по X за цикл, `jump` поднимает её на 1 м.
fn clips() -> Vec<Clip> {
    vec![
        clip("still", 1.0, &[(0.0, [0.0; 3]), (1.0, [0.0; 3])]),
        clip(
            "swing",
            1.0,
            &[
                (0.0, [-1.0, 0.0, 0.0]),
                (0.5, [1.0, 0.0, 0.0]),
                (1.0, [-1.0, 0.0, 0.0]),
            ],
        ),
        clip(
            "jump",
            1.0,
            &[(0.0, [0.0, 1.0, 0.5]), (1.0, [0.0, 1.0, 0.5])],
        ),
    ]
}

fn entries() -> Vec<MatchClip> {
    vec![
        MatchClip {
            clip: STILL,
            velocity: [0.0; 3],
            tag: "stand".to_owned(),
            looping: true,
        },
        MatchClip {
            clip: SWING,
            velocity: [0.0, 0.0, 2.0],
            tag: "stand".to_owned(),
            looping: true,
        },
        MatchClip {
            clip: JUMP,
            velocity: [0.0, 3.0, 0.0],
            tag: "air".to_owned(),
            looping: false,
        },
    ]
}

fn settings() -> MatchSettings {
    MatchSettings {
        bones: vec![1],
        ..MatchSettings::default()
    }
}

fn database() -> Arc<MatchDatabase> {
    Arc::new(MatchDatabase::build("loco", &clips(), &skeleton(), entries(), settings()).unwrap())
}

fn animator() -> Animator {
    let mut animator = Animator::new(
        clips(),
        vec![Motion {
            name: "loco".to_owned(),
            source: MotionSource::Matching {
                database: database(),
            },
        }],
        true,
    )
    .unwrap();
    animator.play("loco", PlayOptions::default()).unwrap();
    animator
}

fn foot(animator: &Animator) -> Vec3 {
    let skeleton = skeleton();
    let mut pose = Pose::rest(&skeleton);
    animator.sample(&skeleton, &mut pose);
    pose.transforms[1].translation
}

fn matched_clip(animator: &Animator) -> String {
    animator.matched().unwrap().clip.to_owned()
}

#[test]
fn first_choice_uses_trajectory_and_search_finds_the_nearest_frame() {
    let database = database();
    let goal = |velocity: [f32; 3]| MatchGoal {
        velocity: velocity.into(),
        ..MatchGoal::default()
    };
    let walking = MatchState::start(&database, &goal([0.0, 0.0, 1.9]));
    assert_eq!((walking.entry, walking.time), (SWING, 0.0));
    let standing = MatchState::start(&database, &goal([0.0, 0.0, 0.1]));
    assert_eq!(standing.entry, STILL);

    // Запрос из кадра swing на 0.3 с находит этот же кадр с нулевой стоимостью.
    let mut query = Vec::new();
    database.query(Some((SWING, 0.3)), Vec3::new(0.0, 0.0, 2.0), &mut query);
    let best = database.search(&query, "stand", true).unwrap();
    assert_eq!(best.entry, SWING);
    assert!((best.time - 0.3).abs() < 1e-5, "{best:?}");
    assert!(best.cost < 1e-8, "{best:?}");
}

#[test]
fn tag_restricts_search_and_a_tag_change_searches_before_the_interval() {
    let mut animator = animator();
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    animator.advance(0.05);
    assert_eq!(matched_clip(&animator), "swing");

    // Скорость меняется, тег нет: до конца интервала поиска клип остаётся прежним.
    animator.set_goal([0.0, 0.0, 0.0], "stand").unwrap();
    animator.advance(0.01);
    assert_eq!(matched_clip(&animator), "swing");

    animator.set_goal([0.0, 0.0, 2.0], "air").unwrap();
    animator.advance(0.001);
    assert_eq!(matched_clip(&animator), "jump");
}

#[test]
fn transition_keeps_the_pose_continuous_and_the_offset_converges() {
    let mut animator = animator();
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    for _ in 0..7 {
        animator.advance(0.05);
    }
    assert_eq!(matched_clip(&animator), "swing");
    let before = foot(&animator);

    animator.set_goal([0.0, 3.0, 0.0], "air").unwrap();
    animator.advance(1e-4);
    assert_eq!(matched_clip(&animator), "jump");
    let after = foot(&animator);
    assert!((after - before).length() < 1e-2, "{before:?} -> {after:?}");

    // Второй переход до затухания первого тоже не даёт скачка.
    animator.advance(0.03);
    let middle = foot(&animator);
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    animator.advance(1e-4);
    assert_ne!(matched_clip(&animator), "jump");
    let back = foot(&animator);
    assert!((back - middle).length() < 1e-2, "{middle:?} -> {back:?}");

    // Через десять полупериодов поза совпадает с клипом без смещения.
    animator.set_goal([0.0, 3.0, 0.0], "air").unwrap();
    for _ in 0..20 {
        animator.advance(0.05);
    }
    assert_eq!(matched_clip(&animator), "jump");
    assert!(
        (foot(&animator) - Vec3::new(0.0, 1.0, 0.5)).length() < 1e-3,
        "{:?}",
        foot(&animator)
    );
}

#[test]
fn continuing_the_same_clip_does_not_add_an_offset() {
    let mut animator = animator();
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    let clips = clips();
    let skeleton = skeleton();
    let mut previous = 0.0;
    for step in 0..40 {
        animator.advance(0.05);
        let frame = animator.matched().unwrap();
        assert_eq!(frame.clip, "swing", "step {step}");
        let expected = (previous + 0.05f32).rem_euclid(1.0);
        assert!((frame.time - expected).abs() < 1e-4, "step {step}");
        previous = frame.time;
        let mut raw = Pose::rest(&skeleton);
        clips[SWING].sample(frame.time, true, &mut raw);
        assert_eq!(foot(&animator), raw.transforms[1].translation);
    }
}

#[test]
fn identical_inputs_give_identical_poses() {
    let mut first = animator();
    let mut second = animator();
    let goals = [
        ([0.0, 0.0, 2.0], "stand"),
        ([0.0, 0.0, 0.0], "stand"),
        ([0.0, 3.0, 0.0], "air"),
        ([0.0, 0.0, 1.5], ""),
    ];
    for (index, (velocity, tag)) in goals.iter().cycle().take(24).enumerate() {
        let speed = 0.5 + index as f32 * 0.1;
        for animator in [&mut first, &mut second] {
            animator.set_goal(*velocity, tag).unwrap();
            animator.set_speed(speed).unwrap();
            animator.advance(0.037);
        }
        assert_eq!(
            foot(&first).to_array().map(f32::to_bits),
            foot(&second).to_array().map(f32::to_bits)
        );
    }
}

#[test]
fn zero_blend_time_switches_instantly() {
    let database = MatchDatabase::build(
        "loco",
        &clips(),
        &skeleton(),
        entries(),
        MatchSettings {
            blend_time: 0.0,
            ..settings()
        },
    )
    .unwrap();
    let mut animator = Animator::new(
        clips(),
        vec![Motion {
            name: "loco".to_owned(),
            source: MotionSource::Matching {
                database: Arc::new(database),
            },
        }],
        true,
    )
    .unwrap();
    animator.play("loco", PlayOptions::default()).unwrap();
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    animator.advance(0.2);
    animator.set_goal([0.0, 3.0, 0.0], "air").unwrap();
    animator.advance(0.01);
    assert_eq!(foot(&animator), Vec3::new(0.0, 1.0, 0.5));
}

#[test]
fn database_rejects_invalid_settings() {
    let build = |entries: Vec<MatchClip>, settings: MatchSettings| {
        MatchDatabase::build("loco", &clips(), &skeleton(), entries, settings).unwrap_err()
    };
    let reason = |error: AnimatorError| match error {
        AnimatorError::InvalidMotion { motion, reason } => {
            assert_eq!(motion, "loco");
            reason
        }
        other => panic!("{other:?}"),
    };
    assert!(reason(build(Vec::new(), settings())).contains("хотя бы один"));
    let mut bad_clip = entries();
    bad_clip[0].clip = 9;
    assert!(reason(build(bad_clip, settings())).contains("вне списка"));
    let mut bad_velocity = entries();
    bad_velocity[1].velocity[2] = f32::NAN;
    assert!(reason(build(bad_velocity, settings())).contains("не конечна"));
    let bad_bone = MatchSettings {
        bones: vec![5],
        ..settings()
    };
    assert!(reason(build(entries(), bad_bone)).contains("вне скелета"));
    let bad_interval = MatchSettings {
        search_interval: 0.0,
        ..settings()
    };
    assert!(reason(build(entries(), bad_interval)).contains("search_interval"));
    let bad_weight = MatchSettings {
        pose_weight: -1.0,
        ..settings()
    };
    assert!(reason(build(entries(), bad_weight)).contains("веса"));
}

#[test]
fn animator_rejects_seek_bad_goals_and_foreign_clips() {
    let mut animator = animator();
    assert!(matches!(
        animator.seek("loco", 0.5),
        Err(AnimatorError::InvalidMotion { .. })
    ));
    animator.set_goal([0.0, 0.0, 2.0], "stand").unwrap();
    assert_eq!(
        animator.set_goal([f32::INFINITY, 0.0, 0.0], "air"),
        Err(AnimatorError::InvalidValue("скорость цели"))
    );
    animator.advance(0.2);
    assert_eq!(matched_clip(&animator), "swing");

    // База ссылается на клип, которого нет у аниматора.
    let error = Animator::new(
        clips()[..1].to_vec(),
        vec![Motion {
            name: "loco".to_owned(),
            source: MotionSource::Matching {
                database: database(),
            },
        }],
        true,
    )
    .unwrap_err();
    assert!(matches!(error, AnimatorError::InvalidMotion { .. }));
}

#[test]
fn slowing_to_idle_does_not_slow_a_gesture_or_lose_cadence_after_chaining() {
    let mut animator = Animator::new(
        clips(),
        vec![
            Motion {
                name: "loco".into(),
                source: MotionSource::Matching {
                    database: database(),
                },
            },
            Motion {
                name: "take".into(),
                source: MotionSource::Clip { clip: JUMP },
            },
        ],
        true,
    )
    .unwrap();
    animator.play("loco", PlayOptions::default()).unwrap();
    animator.set_matching_speed(1.2).unwrap();
    animator.advance(0.05);
    animator
        .play(
            "take",
            PlayOptions {
                looping: Some(false),
                then: Some("loco".into()),
                ..Default::default()
            },
        )
        .unwrap();
    animator.set_matching_speed(1.0 / 2.4).unwrap();
    assert!(animator.set_matching_speed(f32::NAN).is_err());
    animator.advance(0.5);
    assert_eq!(animator.time("take"), Some(0.5));
    animator.set_speed(0.5).unwrap();
    animator.advance(0.5);
    assert_eq!(animator.time("take"), Some(0.75));
    animator.advance(0.6);
    animator.advance(0.12);
    assert!((animator.time("loco").unwrap() - 0.025).abs() < 1e-5);
}

#[test]
fn matching_motion_blends_by_weight_and_reports_no_frame_before_advance() {
    let mut animator = animator();
    assert!(animator.matched().is_none());
    animator.set_goal([0.0, 3.0, 0.0], "air").unwrap();
    animator.set_weight("loco", 0.5, 0.0).unwrap();
    animator.advance(0.01);
    let frame = animator.matched().unwrap();
    assert_eq!((frame.motion, frame.clip), ("loco", "jump"));
    // Половина веса добирается позой покоя.
    assert!((foot(&animator) - Vec3::new(0.0, 0.5, 0.25)).length() < 1e-5);
}
