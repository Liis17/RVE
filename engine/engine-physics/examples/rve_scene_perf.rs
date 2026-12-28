//! CPU benchmark for pose synchronization and scene frame preparation, without a window or GPU.
//! From `build/` run `cargo run --locked --release -p engine-physics --example rve_scene_perf -- ../examples/demo-game/Assets/scenes/physics.rvescene`.
//! Times are in nanoseconds. Use `--cfg count_allocs` in a separate run to count allocations.
//! Compare median_series_ns across identical runs. Individual percentiles include timer
//! overhead and use as few as 62 samples. The combined case advances free-falling boxes
//! throughout warmup and measurement, without collisions or rendering on the GPU.

use engine_physics::{
    BodyHandle, BodyKind, ExactPose, PhysicsSceneBinding, PhysicsSceneDesc, PhysicsSceneSync, Pose,
};
use engine_scene::{RigidBodyKind, SceneDocument, World};
use glam::{Quat, Vec3};
use std::{fmt::Write as _, hint::black_box as bb, time::Instant};

#[cfg(count_allocs)]
mod allocation_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    struct Counter;
    static CALLS: AtomicU64 = AtomicU64::new(0);
    #[global_allocator]
    static ALLOCATOR: Counter = Counter;

    // SAFETY: forward the original pointer, layout and size to the same system allocator.
    // Incrementing the atomic counter does not allocate.
    unsafe impl GlobalAlloc for Counter {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            CALLS.fetch_add(1, Relaxed);
            unsafe { System.alloc(l) }
        }
        unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
            CALLS.fetch_add(1, Relaxed);
            unsafe { System.alloc_zeroed(l) }
        }
        unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
            CALLS.fetch_add(1, Relaxed);
            unsafe { System.realloc(p, l, n) }
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            unsafe { System.dealloc(p, l) }
        }
    }

    pub fn count(f: impl FnOnce()) -> u64 {
        let start = CALLS.load(Relaxed);
        f();
        CALLS.load(Relaxed) - start
    }
}

fn read(s: &str) -> World {
    World::from_document(&SceneDocument::parse("bench.rvescene", s).unwrap()).unwrap()
}

fn flat(n: usize, m: usize, wide: bool) -> World {
    let mut s = String::from("[[objects]]\nid='camera'\n[objects.camera]\n");
    for i in 1..n {
        writeln!(s, "[[objects]]\nid='n{i}'").unwrap();
        if i <= m {
            writeln!(
                s,
                "[objects.transform]\nposition=[{},3,0]\n\
                 [objects.rigid_body]\nkind='dynamic'\n[objects.collider]\nshape='box'",
                i * 4
            )
            .unwrap();
        } else if wide {
            writeln!(s, "parent='n1'").unwrap();
        }
    }
    read(&s)
}

fn hierarchy(depth: usize, disabled: bool) -> World {
    let mut s = String::from("[[objects]]\nid='cam'\n[objects.camera]\n");
    for i in 0..4096 {
        writeln!(s, "[[objects]]\nid='n{i}'").unwrap();
        if i % depth > 0 {
            writeln!(s, "parent='n{}'", i - 1).unwrap();
        } else if disabled && (i / depth).is_multiple_of(2) {
            writeln!(s, "active=false").unwrap();
        }
    }
    read(&s)
}

fn timed(name: &str, it: usize, mut f: impl FnMut(usize)) {
    let mut frame = Vec::with_capacity(31 * it);
    let mut series = Vec::with_capacity(31);
    for i in 0..12 {
        f(i);
    }
    #[cfg(count_allocs)]
    {
        let count = allocation_probe::count(|| f(13));
        eprintln!("alloc,{name},{count}");
    }
    for k in 0..31 {
        let group = Instant::now();
        for i in 0..it {
            let t = Instant::now();
            f(k * it + i);
            frame.push(t.elapsed().as_nanos() as u64);
        }
        series.push((group.elapsed().as_nanos() / it as u128) as u64);
    }
    frame.sort_unstable();
    series.sort_unstable();
    println!(
        "{name},{},{},{}",
        series[15],
        frame[frame.len() / 2],
        frame[(frame.len() * 95).div_ceil(100) - 1]
    );
}

fn pose(name: &str, mut w: World, count: usize, it: usize) {
    let objects = w
        .objects()
        .iter()
        .filter(|o| {
            o.rigid_body
                .as_ref()
                .is_some_and(|b| matches!(b.kind, RigidBodyKind::Dynamic))
        })
        .map(|o| o.handle)
        .collect::<Vec<_>>();
    let bindings = objects
        .iter()
        .enumerate()
        .map(|(i, o)| PhysicsSceneBinding {
            body: BodyHandle(i as u64 + 1),
            object: *o,
            kind: BodyKind::Dynamic,
            character_controller: None,
        })
        .collect();
    let mut sync = PhysicsSceneSync::new(&w, bindings).unwrap();
    let inputs = [0., 1.].map(|d| {
        objects
            .iter()
            .take(count)
            .enumerate()
            .map(|(i, _)| {
                (
                    BodyHandle(i as u64 + 1),
                    Pose::new(
                        Vec3::new(i as f32 + d, 1., 0.),
                        Quat::from_rotation_y(0.2 + d * 0.5),
                    )
                    .unwrap()
                    .into(),
                )
            })
            .collect::<Vec<(_, ExactPose)>>()
    });
    assert_eq!(count, inputs[0].len());
    timed(name, it, |i| {
        sync.apply_physics_poses(bb(&mut w), bb(&inputs[i % 2]))
            .unwrap()
    });
}

fn main() {
    println!("case,median_series_ns,frame_p50_ns,frame_p95_ns");
    let game = std::fs::read_to_string(std::env::args().nth(1).expect("path to physics.rvescene"))
        .unwrap();
    let w = read(&game);
    eprintln!("demo={} objects", w.objects().len());
    pose("demo_6", w, 6, 256);
    for (n, m, count, it, wide) in [
        (1001, 100, 100, 8, false),
        (10001, 100, 100, 2, false),
        (10001, 500, 500, 2, false),
        (10001, 500, 0, 512, false),
        (10001, 500, 1, 32, false),
        (10001, 100, 100, 2, true),
    ] {
        pose(
            &format!("pose_{n}_{count}{}", if wide { "_wide" } else { "" }),
            flat(n, m, wide),
            count,
            it,
        );
    }
    for d in [1, 8, 32, 64, 128, 512] {
        let mut w = hierarchy(d, false);
        timed(&format!("frame_{d}"), 8, |_| {
            bb(w.build_frame());
        });
    }
    let mut w = hierarchy(128, true);
    timed("frame_hidden_128", 8, |_| {
        bb(w.build_frame());
    });
    let mut w = flat(10001, 500, false);
    let desc = PhysicsSceneDesc::from_world(&w, &[], Vec3::new(0., -9.81, 0.), 60, 4).unwrap();
    let (mut step, bindings) = desc.build().unwrap();
    let mut sync = PhysicsSceneSync::new(&w, bindings).unwrap();
    timed("step_sync_render_restore_10001_500", 2, |_| {
        let s = step.advance_step(step.fixed_dt(), []).unwrap();
        assert_eq!(s.poses.len(), 500);
        sync.apply_physics_poses(&mut w, &s.poses).unwrap();
        sync.record_interpolation(
            &s.poses,
            &s.previous_poses,
            s.substeps,
            s.interpolation_alpha,
        );
        sync.apply_render_poses(&mut w).unwrap();
        bb(w.build_frame());
        sync.restore_physics_poses(&mut w);
    });
}
