//! CPU mirror of the shared foliage wind shader.
use super::Wind;
pub fn displacement(wind: Wind, time: f32, position: [f32; 3], bend: f32, height: f32) -> [f32; 3] {
    if wind.strength == 0. {
        return [0.; 3];
    }
    let angle = wind.direction.to_radians();
    let direction = [angle.sin(), angle.cos()];
    let q = [
        position[0] * wind.gust_frequency - direction[0] * time * wind.gust_frequency,
        position[2] * wind.gust_frequency - direction[1] * time * wind.gust_frequency,
    ];
    let cell = [q[0].floor() as i32, q[1].floor() as i32];
    let f = q.map(|v| {
        let f = v - v.floor();
        f * f * (3. - 2. * f)
    });
    let value = |x: i32, z: i32| super::unit(x as u32 ^ super::hash(z as u32));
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
    let h = height.clamp(0., 1.);
    let amount = bend * wind.strength * (1. + wind.gust_strength * (2. * noise - 1.)) * h * h;
    [direction[0] * amount, 0., direction[1] * amount]
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn zero_strength_and_base() {
        assert_eq!(
            displacement(Wind::default(), 3., [-4., 2., 7.], 4., 1.),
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
                0.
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
        let bound = 4. * wind.strength * (1. + wind.gust_strength);
        assert_ne!(
            displacement(wind, 0., [-3., 0., 7.], 4., 1.),
            displacement(wind, 1., [-3., 0., 7.], 4., 1.)
        );
        for i in -100..100 {
            let pos = [i as f32 * 0.7, 0., i as f32 * -0.3];
            let d = displacement(wind, i as f32, pos, 4., 1.);
            assert_eq!(d, displacement(wind, i as f32, pos, 4., 1.));
            assert!(d.iter().map(|v| v * v).sum::<f32>().sqrt() <= bound + 1e-5);
            assert!(d[0] > 0. && d[2].abs() < 1e-4);
        }
    }
}
