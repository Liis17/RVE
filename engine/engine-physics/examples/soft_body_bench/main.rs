//! Замер мягких зон персонажа: размер сетки, время построения и время тика 60 Гц.

use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::Instant;

use engine_physics::soft::{
    RegionInterior, SoftBody, SoftBodySettings, SoftCage, SoftRegion, build_soft_regions,
    step_soft_bodies,
};
use engine_physics::{ExactPose, ExactPosition};
use glam::Vec3;

mod torso;

const TICK: f32 = 1.0 / 60.0;
const GRAVITY: Vec3 = Vec3::new(0.0, -9.81, 0.0);
const WARMUP_TICKS: usize = 60;
const MEASURED_TICKS: usize = 300;
const MESH_SPACING: f32 = 0.005;
const BUILD_RUNS: usize = 5;

fn percentile(samples: &mut [f64], percentile: f64) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[((samples.len() - 1) as f64 * percentile).round() as usize]
}

/// Время тика в миллисекундах вместе с обновлением целей. Персонаж подпрыгивает дважды в секунду.
fn measure(
    cages: &[Arc<SoftCage>],
    settings: SoftBodySettings,
    characters: usize,
    threads: usize,
) -> Result<Vec<f64>, Box<dyn std::error::Error>> {
    let mut bodies = Vec::new();
    for _ in 0..characters {
        for cage in cages {
            bodies.push(SoftBody::new(
                Arc::clone(cage),
                settings,
                ExactPose::IDENTITY,
            )?);
        }
    }
    let threads = NonZeroUsize::new(threads).ok_or("threads must be positive")?;
    let mut samples = Vec::with_capacity(MEASURED_TICKS);
    for tick in 0..WARMUP_TICKS + MEASURED_TICKS {
        let height = 0.05 * (tick as f32 * TICK * 2.0 * std::f32::consts::TAU).sin();
        let origin = ExactPosition::from(Vec3::new(0.0, height, 0.0));
        let started = Instant::now();
        for body in &mut bodies {
            let cage = Arc::clone(body.cage());
            body.set_targets(origin, cage.nodes())?;
        }
        step_soft_bodies(&mut bodies, TICK, GRAVITY, threads)?;
        if tick >= WARMUP_TICKS {
            samples.push(started.elapsed().as_secs_f64() * 1000.0);
        }
    }
    if bodies
        .iter()
        .any(|body| body.positions().any(|node| !node.is_finite()))
    {
        return Err("soft body simulation diverged".into());
    }
    Ok(samples)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (positions, triangles) = torso::mesh(MESH_SPACING);
    let regions = torso::regions();
    println!(
        "mesh: {} vertices, {} triangles, height {} m, {} regions",
        positions.len(),
        triangles.len(),
        torso::HEIGHT,
        regions.len(),
    );
    println!(
        "resolution | microsteps | cell, mm | nodes | free | tets | build, ms | characters | threads | p50, ms | p95, ms"
    );
    let usual = SoftBodySettings::default();
    let coarse = SoftBodySettings {
        microsteps: 4,
        ..usual
    };
    for (resolution, settings) in [
        (6, usual),
        (8, usual),
        (10, usual),
        (10, coarse),
        (12, usual),
        (16, usual),
    ] {
        let mut builds = Vec::new();
        let mut cages = Vec::new();
        for _ in 0..BUILD_RUNS {
            let started = Instant::now();
            cages = build_soft_regions(&positions, &triangles, &regions, resolution)?;
            builds.push(started.elapsed().as_secs_f64() * 1000.0);
        }
        let build = percentile(&mut builds, 0.5);
        let cages: Vec<_> = cages.into_iter().map(Arc::new).collect();
        let nodes: usize = cages.iter().map(|cage| cage.nodes().len()).sum();
        let free = cages
            .iter()
            .flat_map(|cage| cage.softness())
            .filter(|softness| **softness > 0.0)
            .count();
        let tetrahedra: usize = cages.iter().map(|cage| cage.tetrahedra().len()).sum();
        for (characters, threads) in [(1, 1), (1, 2), (4, 1), (4, 4), (16, 1), (16, 4)] {
            let mut samples = measure(&cages, settings, characters, threads)?;
            println!(
                "{resolution} | {} | {:.1} | {nodes} | {free} | {tetrahedra} | {build:.1} | {characters} | {threads} | {:.3} | {:.3}",
                settings.microsteps,
                cages[0].cell_size() * 1000.0,
                percentile(&mut samples, 0.50),
                percentile(&mut samples, 0.95),
            );
        }
    }
    Ok(())
}
