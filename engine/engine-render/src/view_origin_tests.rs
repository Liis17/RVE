//! Кадр с точкой отсчёта вида: мировой рисунок не зависит от сектора камеры, а сдвиг в сантиметр
//! виден на 10 000 км от нуля.

use crate::fog::noise_offsets;
use crate::frame::ripple_origin_phases;
use crate::particles::*;
use crate::temporal::{Extent, TemporalKey, TemporalState};
use crate::terrain::TerrainOrigin;
use crate::terrain_foliage::{Wind, wind};
use crate::*;
use engine_core::position::WorldPosition;

const FAR: f64 = 1e7;

fn at(x: f64, z: f64) -> WorldPosition {
    WorldPosition::from_meters([x, 0.0, z]).unwrap()
}

fn origins() -> [ViewOrigin; 2] {
    let origin = ViewOrigin::around(at(FAR, -FAR));
    let ViewOrigin::Relative(center) = origin else {
        unreachable!()
    };
    let next = center.translated([1024.0, 0.0, -1024.0]).unwrap();
    [origin, ViewOrigin::Relative(next)]
}

/// Одна мировая точка в двух соседних точках отсчёта.
fn seen_from_both() -> [(ViewOrigin, [f32; 3]); 2] {
    let point = WorldPoint::Exact(at(FAR + 500.0, -FAR - 500.0));
    origins().map(|origin| (origin, point.in_view(origin).unwrap()))
}

fn cyclic(difference: f32, period: f32) -> f32 {
    let rest = difference.rem_euclid(period);
    rest.min(period - rest)
}

#[test]
fn world_patterns_do_not_move_when_the_camera_enters_another_sector() {
    let breeze = Wind {
        direction: 30.0,
        strength: 8.0,
        gust_strength: 0.7,
        gust_frequency: 0.13,
    };
    let [a, b] = seen_from_both().map(|(origin, point)| {
        let gust = wind::velocity(breeze, 1234.5, origin, point);
        let tree = tree::origin_phase(origin) + point[0] * 0.37 + point[2] * 0.53;
        let ripple = ripple_origin_phases(origin)[4] + (0.10 * point[0] - 0.81 * point[2]) * 114.0;
        (gust, tree, ripple)
    });
    for axis in 0..3 {
        assert!((a.0[axis] - b.0[axis]).abs() < 1e-2, "{a:?} {b:?}");
    }
    let turn = std::f32::consts::TAU;
    assert!(cyclic(a.1 - b.1, turn) < 1e-3);
    // Волна длиной 5 см: фаза держится с точностью f32-произведения на сотнях метров.
    assert!(cyclic(a.2 - b.2, turn) < 0.05);

    let volume = FogVolume {
        wind: [0.3, 0.1, -0.2],
        ..FogVolume::default()
    };
    let period = f64::from(volume.noise_scale) * 4.0;
    let [a, b] = seen_from_both().map(|(origin, point)| {
        let offsets = noise_offsets(&volume, 77.0, period, origin);
        [1.0, 2.7_f32]
            .into_iter()
            .zip(offsets)
            .map(|(scale, offset)| point[0] / period as f32 * scale + offset[0])
            .collect::<Vec<_>>()
    });
    for (a, b) in a.into_iter().zip(b) {
        assert!(cyclic(a - b, 1.0) < 1e-3, "{a} {b}");
    }
}

#[test]
fn temporal_history_survives_sector_changes_and_resets_with_the_mode() {
    let extent = Extent {
        width: 64,
        height: 32,
    };
    let key = TemporalKey {
        render_extent: extent,
        output_extent: extent,
        anti_aliasing: AntiAliasing::Taa,
        debug_view: 0,
    };
    // Неподвижная камера: смена точки отсчёта меняет только запись её матрицы.
    let [first, second] = seen_from_both().map(|(origin, eye)| {
        let mut view = IDENTITY_MATRIX;
        view[3] = [-eye[0], -eye[1], -eye[2], 1.0];
        (origin, view)
    });
    let mut state = TemporalState::default();
    state.submitted(state.plan(key, first.0, first.1, false));
    let plan = state.plan(key, second.0, second.1, false);
    assert!(!plan.reset_history);
    // Скорость неподвижного объекта равна нулю.
    assert_eq!(plan.previous_view_projection, second.1);
    assert!(
        state
            .plan(key, ViewOrigin::Absolute, first.1, false)
            .reset_history
    );
}

#[test]
fn terrain_nodes_keep_their_step_far_from_the_world_origin() {
    let [view, _] = origins();
    let eye = [100.0, 3.0, -40.0];
    let (cell, height) = (0.5_f32, 0.01_f32);
    // Ландшафт начинается в нуле мира: индексы узлов у камеры — десятки миллионов.
    let origin = TerrainOrigin::new(WorldPoint::default(), view, eye, cell, height).unwrap();
    let exact = view.to_meters();
    let first = ((exact[0] + 100.0) / 0.5) as i32;
    for index in first..first + 8 {
        let expected = f64::from(index) * 0.5 - exact[0];
        assert!((f64::from(origin.at(0, index, cell)) - expected).abs() < 1e-3);
        assert_eq!(
            origin.at(0, index + 1, cell) - origin.at(0, index, cell),
            cell
        );
    }
    // Прежние координаты вида — без изменений до бита.
    let absolute = TerrainOrigin::new(
        WorldPoint::from_meters([13.25, -5.5, 2.75]),
        ViewOrigin::Absolute,
        eye,
        cell,
        height,
    );
    assert_eq!(absolute, Some([13.25, -5.5, 2.75].into()));
    assert!(
        TerrainOrigin::new(
            WorldPoint::from_meters([1e20, 0.0, 0.0]),
            view,
            eye,
            cell,
            height
        )
        .is_none()
    );
}

fn step(position: WorldPosition) -> StepInput<'static> {
    let desc = ParticleEmitterDesc::default();
    StepInput {
        capacity: 16,
        emitting: true,
        rate: 40.0,
        bursts: &[],
        duration: 1.0,
        looping: true,
        lifetime_max: 10.0,
        place: SpawnPlace::new(&desc, IDENTITY_MATRIX, WorldPoint::Exact(position)),
        step: 0.1,
    }
}

#[test]
fn particles_keep_one_base_near_their_emitter_and_move_it_once() {
    let start = at(FAR + 0.01, 0.0);
    let first = ParticleEmitterState::default().plan_step(&step(start));
    let base = ViewOrigin::around(start);
    assert_eq!((first.next.base(), first.rebase), (base, None));
    let local = WorldPoint::Exact(start).in_view(base).unwrap();
    assert_eq!(first.spawns[0].transform[3][..3], local);

    // До 1024 м от базы источник её не меняет, дальше живые частицы переносятся до рождений.
    let near = start.translated([900.0, 0.0, 0.0]).unwrap();
    let second = first.next.plan_step(&step(near));
    assert_eq!((second.next.base(), second.rebase), (base, None));
    let far = start.translated([3000.0, 0.0, 0.0]).unwrap();
    let third = second.next.plan_step(&step(far));
    let moved = ViewOrigin::around(far);
    let rebase = third.rebase.unwrap();
    assert_eq!(third.next.base(), moved);
    assert_eq!((rebase.first, rebase.count), (0, second.next.occupied()));
    let shift = base.offset_from(moved).unwrap().map(|value| value as f32);
    assert_eq!(rebase.shift, shift);
    let origin = |state: &ParticleEmitterState| state.batches().next().unwrap().origin;
    assert_eq!(
        origin(&third.next).min[0],
        origin(&second.next).min[0] + shift[0]
    );
    // Неотправленный кадр не меняет состояние: план повторяется тем же.
    assert_eq!(second.next.plan_step(&step(far)), third);

    // Без шага база прежняя, а вид только пересчитывает сдвиг.
    let idle = second.next.plan_step(&StepInput {
        step: 0.0,
        ..step(far)
    });
    assert_eq!((idle.next.base(), idle.rebase), (base, None));
    for view in origins() {
        let offset = base_offset(base, view).unwrap();
        let drawn = f64::from(offset[0]) + f64::from(local[0]);
        assert!((view.to_meters()[0] + drawn - start.to_meters()[0]).abs() < 1e-3);
    }
}

#[test]
fn particles_without_an_exact_place_stay_in_metres() {
    let place = SpawnPlace::new(
        &ParticleEmitterDesc::default(),
        IDENTITY_MATRIX,
        WorldPoint::from_meters([1e20, 5.0, 0.0]),
    );
    let input = StepInput {
        place,
        ..step(at(0.0, 0.0))
    };
    let plan = ParticleEmitterState::default().plan_step(&input);
    assert_eq!(plan.next.base(), ViewOrigin::Absolute);
    assert_eq!(plan.spawns[0].transform[3], [1e20, 5.0, 0.0, 1.0]);
    assert!(base_offset(ViewOrigin::Absolute, origins()[0]).is_none());
}

#[test]
fn bursts_a_centimetre_apart_keep_their_places() {
    let place = |position| {
        SpawnPlace::new(
            &ParticleEmitterDesc::default(),
            IDENTITY_MATRIX,
            WorldPoint::Exact(position),
        )
    };
    let start = at(FAR, 0.0);
    let mut state = ParticleEmitterState::default();
    state.queue_burst(1, place(start));
    state.queue_burst(1, place(start.translated([0.01, 0.0, 0.0]).unwrap()));
    let plan = state.plan_step(&StepInput {
        emitting: false,
        ..step(start)
    });
    let [a, b] = [0, 1].map(|index: usize| plan.spawns[index].transform[3][0]);
    assert!((b - a - 0.01).abs() < 1e-4);
}

#[test]
fn built_in_shaders_read_the_eye_in_view_coordinates() {
    // `camera_position` хранит мировые метры только для пользовательских шейдеров.
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/shaders");
    for entry in std::fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        let source = std::fs::read_to_string(&path).unwrap();
        assert!(!source.contains("frame.camera_position"), "{path:?}");
    }
}
