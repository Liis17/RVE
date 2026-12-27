//! CPU mirror of the shared foliage wind shader.
use super::Wind;
use engine_core::position::ViewOrigin;
/// Advected noise coordinates, reduced before converting to GPU precision.
/// The shader wraps both lattice coordinates at the same period. Positions are relative to
/// `origin`, whose own lattice coordinate is absorbed here, so gusts stay fixed in the world.
pub(crate) fn phase(wind: Wind, time: f64, origin: ViewOrigin) -> [f32; 2] {
    let angle = wind.direction.to_radians();
    let [x, _, z] = origin.to_meters();
    [(angle.sin(), x), (angle.cos(), z)].map(|(direction, origin)| {
        ((f64::from(direction) * time - origin) * f64::from(wind.gust_frequency)).rem_euclid(256.)
            as f32
    })
}
/// CPU mirror of scene_wind.glsl, also used by particle acceleration. `position` is relative to
/// `origin`.
pub fn velocity(wind: Wind, time: f64, origin: ViewOrigin, position: [f32; 3]) -> [f32; 3] {
    if wind.strength == 0. {
        return [0.; 3];
    }
    let angle = wind.direction.to_radians();
    let direction = [angle.sin(), angle.cos()];
    let phase = phase(wind, time, origin);
    let q = [
        position[0] * wind.gust_frequency - phase[0],
        position[2] * wind.gust_frequency - phase[1],
    ];
    let cell = [q[0].floor() as i32, q[1].floor() as i32];
    let f = q.map(|v| {
        let f = v - v.floor();
        f * f * (3. - 2. * f)
    });
    let value = |x: i32, z: i32| super::unit((x as u32 & 255) ^ super::hash(z as u32 & 255));
    let mix = |a: f32, b: f32, t: f32| a * (1. - t) + b * t;
    let noise = mix(
        mix(
            value(cell[0], cell[1]),
            value(cell[0].wrapping_add(1), cell[1]),
            f[0],
        ),
        mix(
            value(cell[0], cell[1].wrapping_add(1)),
            value(cell[0].wrapping_add(1), cell[1].wrapping_add(1)),
            f[0],
        ),
        f[1],
    );
    let amount = wind.strength * (1. + wind.gust_strength * (2. * noise - 1.));
    [direction[0] * amount, 0., direction[1] * amount]
}
pub fn displacement(
    wind: Wind,
    time: f64,
    position: [f32; 3],
    bend: f32,
    height: f32,
    instance_height: f32,
) -> [f32; 3] {
    let v = velocity(wind, time, ViewOrigin::Absolute, position).map(|v| v * bend);
    let response = v.iter().map(|v| v * v).sum::<f32>().sqrt();
    let h = height.clamp(0., 1.);
    v.map(|v| v * (0.5 * instance_height / (1. + response)) * h * h)
}

#[cfg(test)]
mod tests {
    #[test]
    fn long_running_phase_keeps_frame_steps_and_periodic_displacement_smooth() {
        let wind = Wind {
            direction: 0.,
            strength: 8.,
            gust_strength: 1.,
            gust_frequency: 1.,
        };
        let step = 1. / 60.;
        for time in [1., 100_000.] {
            let a = phase(wind, time, ViewOrigin::Absolute)[1];
            let b = phase(wind, time + step, ViewOrigin::Absolute)[1];
            assert!((f64::from(b - a) - step).abs() < 1e-4);
        }
        let sample = |time| displacement(wind, time, [0.3, 0., 0.7], 1., 1., 1.);
        for (small, large) in [(1., 100_097.), (160., 100_000.)] {
            for offset in [0., step, 2. * step] {
                assert_eq!(sample(small + offset), sample(large + offset));
            }
        }
        for offset in [-step, 0., step] {
            let a = sample(256. + offset);
            let b = sample(512. + offset);
            assert_eq!(a, b);
        }
        for direction in [0., 37., 90., 215.] {
            let wind = Wind { direction, ..wind };
            for component in [direction.to_radians().sin(), direction.to_radians().cos()] {
                if component.abs() < 0.01 {
                    continue;
                }
                let wrap = 256. / f64::from(component.abs());
                let a = displacement(wind, wrap - 1e-4, [0.3, 0., 0.7], 1., 1., 1.);
                let b = displacement(wind, wrap + 1e-4, [0.3, 0., 0.7], 1., 1., 1.);
                assert!(a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4));
            }
        }
        let before = sample(256. - 1e-4);
        let after = sample(256. + 1e-4);
        assert!(before.iter().zip(after).all(|(a, b)| (a - b).abs() < 1e-4));
    }

    use super::*;
    #[test]
    fn maximum_wind_keeps_card_upright() {
        let wind = Wind {
            strength: 50.,
            gust_strength: 1.,
            ..Wind::default()
        };
        for instance_height in [0.01, 0.6, 1., 100.] {
            for time in 0..100 {
                for h in [0., 0.25, 0.5, 1.] {
                    let d = displacement(wind, time as f64, [3., 0., 7.], 4., h, instance_height);
                    let y = h * instance_height + d[1];
                    let length = (y * y + d[0] * d[0] + d[2] * d[2]).sqrt();
                    assert!(y >= h * instance_height);
                    assert!(
                        length <= 1.12 * h * instance_height,
                        "card length {length}, displacement {d:?}"
                    );
                }
            }
        }
    }
    #[test]
    fn deformed_card_and_mesh_fit_cull_sphere() {
        let wind = Wind {
            strength: 50.,
            gust_strength: 1.,
            ..Wind::default()
        };
        for mesh in [false, true] {
            let mut ty = super::super::tests::ty(0);
            ty.wind_bend = 4.;
            ty.scale = [0.2, 1.7];
            if mesh {
                ty.kind = Some(super::super::FoliageKind::Mesh);
            }
            let radius = super::super::radius(&ty, wind);
            for time in 0..100 {
                let d = displacement(
                    wind,
                    time as f64,
                    [3., 0., 7.],
                    ty.wind_bend,
                    1.,
                    ty.height * ty.scale[1],
                );
                let corner = [
                    0.5 * ty.scale[1] + d[0],
                    ty.height * ty.scale[1],
                    0.5 * ty.scale[1] + d[2],
                ];
                assert!(corner.iter().map(|v| v * v).sum::<f32>().sqrt() <= radius);
            }
        }
    }
    #[test]
    fn zero_strength_and_base() {
        assert_eq!(
            displacement(Wind::default(), 3., [-4., 2., 7.], 4., 1., 1.),
            [0.; 3]
        );
        assert_eq!(
            displacement(
                Wind {
                    strength: 8.,
                    ..Wind::default()
                },
                3.,
                [-4., 2., 7.],
                4.,
                0.,
                1.
            ),
            [0.; 3]
        );
    }
    #[test]
    fn deterministic_bounded_and_moving() {
        let wind = Wind {
            direction: 90.,
            strength: 8.,
            gust_strength: 0.5,
            gust_frequency: 0.5,
        };
        let response = 4. * wind.strength * (1. + wind.gust_strength);
        let bound = 0.5 * response / (1. + response);
        assert_ne!(
            displacement(wind, 0., [-3., 0., 7.], 4., 1., 1.),
            displacement(wind, 1., [-3., 0., 7.], 4., 1., 1.)
        );
        for i in -100..100 {
            let pos = [i as f32 * 0.7, 0., i as f32 * -0.3];
            let d = displacement(wind, i as f64, pos, 4., 1., 1.);
            assert_eq!(d, displacement(wind, i as f64, pos, 4., 1., 1.));
            assert!(d.iter().map(|v| v * v).sum::<f32>().sqrt() <= bound + 1e-5);
            assert!(d[0] > 0. && d[2].abs() < 1e-4);
        }
    }
}
