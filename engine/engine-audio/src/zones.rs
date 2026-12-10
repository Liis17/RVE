use engine_scene::AudioZoneShape;

pub(crate) struct ZoneRng(u64);

impl ZoneRng {
    pub(crate) fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    pub(crate) fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 * (1.0 / ((1_u64 << 53) as f64))
    }

    pub(crate) fn exponential_delay(&mut self, events_per_minute: f32) -> f64 {
        let uniform = self.unit().max(f64::MIN_POSITIVE);
        -uniform.ln() / (f64::from(events_per_minute) / 60.0)
    }
}

pub(crate) fn contains(shape: &AudioZoneShape, point: [f32; 3]) -> bool {
    match shape {
        AudioZoneShape::Box { half_extents } => point
            .into_iter()
            .zip(half_extents)
            .all(|(value, extent)| value.abs() <= *extent),
        AudioZoneShape::Sphere { radius } => length_squared(point) <= radius * radius,
        AudioZoneShape::Line { start, end } => {
            length_squared(sub(point, closest_line_point(*start, *end, point))) <= 1e-10
        }
    }
}

#[cfg(test)]
fn closest_point(shape: &AudioZoneShape, point: [f32; 3]) -> [f32; 3] {
    if contains(shape, point) {
        return point;
    }
    match shape {
        AudioZoneShape::Box { half_extents } => std::array::from_fn(|index| {
            point[index].clamp(-half_extents[index], half_extents[index])
        }),
        AudioZoneShape::Sphere { radius } => {
            let length = length_squared(point).sqrt();
            if length > 0.0 {
                scale(point, *radius / length)
            } else {
                [*radius, 0.0, 0.0]
            }
        }
        AudioZoneShape::Line { start, end } => closest_line_point(*start, *end, point),
    }
}

pub(crate) fn closest_point_world(
    shape: &AudioZoneShape,
    basis: [[f32; 3]; 3],
    origin: [f32; 3],
    point: [f32; 3],
    local_point: Option<[f32; 3]>,
) -> [f32; 3] {
    if local_point.is_some_and(|local| contains(shape, local)) {
        return point;
    }
    match shape {
        AudioZoneShape::Box { half_extents } => transform_point(
            basis,
            origin,
            closest_box_world(*half_extents, basis, origin, point),
        ),
        AudioZoneShape::Sphere { radius } => transform_point(
            basis,
            origin,
            closest_sphere_world(*radius, basis, origin, point),
        ),
        AudioZoneShape::Line { start, end } => {
            let start = transform_point(basis, origin, *start);
            let end = transform_point(basis, origin, *end);
            closest_line_point(start, end, point)
        }
    }
}

pub(crate) fn sample_point(shape: &AudioZoneShape, rng: &mut ZoneRng) -> [f32; 3] {
    match shape {
        AudioZoneShape::Box { half_extents } => std::array::from_fn(|index| {
            let unit = rng.unit() as f32;
            (unit * 2.0 - 1.0) * half_extents[index]
        }),
        AudioZoneShape::Sphere { radius } => {
            let y = (rng.unit() as f32) * 2.0 - 1.0;
            let angle = (rng.unit() as f32) * std::f32::consts::TAU;
            let radial = (1.0 - y * y).max(0.0).sqrt();
            let distance = *radius * (rng.unit() as f32).cbrt();
            [
                distance * radial * angle.cos(),
                distance * y,
                distance * radial * angle.sin(),
            ]
        }
        AudioZoneShape::Line { start, end } => {
            let t = rng.unit() as f32;
            add(*start, scale(sub(*end, *start), t))
        }
    }
}

fn closest_line_point(start: [f32; 3], end: [f32; 3], point: [f32; 3]) -> [f32; 3] {
    let segment = sub(end, start);
    let length = length_squared(segment);
    if length == 0.0 {
        return start;
    }
    let t = (dot(sub(point, start), segment) / length).clamp(0.0, 1.0);
    add(start, scale(segment, t))
}

fn closest_box_world(
    half_extents: [f32; 3],
    basis: [[f32; 3]; 3],
    origin: [f32; 3],
    point: [f32; 3],
) -> [f32; 3] {
    let matrix = gram_matrix(basis);
    let relative = sub(point, origin).map(f64::from);
    let rhs = std::array::from_fn(|index| dot64(basis[index].map(f64::from), relative));
    let extents = half_extents.map(f64::from);
    let mut closest = [0.0; 3];
    let mut best_distance = f64::INFINITY;

    for mut encoded in 0..27 {
        let mut status = [0_u8; 3];
        let mut local = [0.0; 3];
        let mut free = Vec::new();
        for index in 0..3 {
            status[index] = (encoded % 3) as u8;
            encoded /= 3;
            match status[index] {
                0 => free.push(index),
                1 => local[index] = -extents[index],
                _ => local[index] = extents[index],
            }
        }

        let mut free_rhs = rhs;
        for index in 0..3 {
            if status[index] != 0 {
                for free_index in &free {
                    free_rhs[*free_index] -= matrix[*free_index][index] * local[index];
                }
            }
        }
        let Some(solution) = solve_free(&matrix, free_rhs, &free) else {
            continue;
        };
        let mut valid = true;
        for index in &free {
            if solution[*index] < -extents[*index] - 1e-9
                || solution[*index] > extents[*index] + 1e-9
            {
                valid = false;
                break;
            }
            local[*index] = solution[*index].clamp(-extents[*index], extents[*index]);
        }
        if !valid {
            continue;
        }
        let world = transform_point(basis, origin, local.map(|value| value as f32));
        let delta = sub(point, world).map(f64::from);
        let distance = dot64(delta, delta);
        if distance < best_distance {
            best_distance = distance;
            closest = local;
        }
    }
    closest.map(|value| value as f32)
}

fn closest_sphere_world(
    radius: f32,
    basis: [[f32; 3]; 3],
    origin: [f32; 3],
    point: [f32; 3],
) -> [f32; 3] {
    if radius == 0.0 {
        return [0.0; 3];
    }
    let matrix = gram_matrix(basis);
    let relative = sub(point, origin).map(f64::from);
    let rhs = std::array::from_fn(|index| dot64(basis[index].map(f64::from), relative));
    let radius = f64::from(radius);
    let mut low = 0.0;
    let mut high = (dot64(rhs, rhs).sqrt() / radius).max(f64::MIN_POSITIVE);
    for _ in 0..128 {
        let Some(solution) = solve_regularized(&matrix, rhs, high) else {
            return [0.0; 3];
        };
        if dot64(solution, solution) <= radius * radius {
            break;
        }
        high *= 2.0;
    }
    for _ in 0..64 {
        let middle = (low + high) * 0.5;
        let Some(solution) = solve_regularized(&matrix, rhs, middle) else {
            return [0.0; 3];
        };
        if dot64(solution, solution) > radius * radius {
            low = middle;
        } else {
            high = middle;
        }
    }
    solve_regularized(&matrix, rhs, high)
        .unwrap_or([0.0; 3])
        .map(|value| value as f32)
}

fn gram_matrix(basis: [[f32; 3]; 3]) -> [[f64; 3]; 3] {
    std::array::from_fn(|row| {
        std::array::from_fn(|column| dot64(basis[row].map(f64::from), basis[column].map(f64::from)))
    })
}

fn solve_free(matrix: &[[f64; 3]; 3], rhs: [f64; 3], free: &[usize]) -> Option<[f64; 3]> {
    let mut augmented = [[0.0; 4]; 3];
    let count = free.len();
    for (row, &matrix_row) in free.iter().enumerate() {
        for (column, &matrix_column) in free.iter().enumerate() {
            augmented[row][column] = matrix[matrix_row][matrix_column];
        }
        augmented[row][count] = rhs[matrix_row];
    }
    solve_augmented(&mut augmented, count).map(|solution| {
        let mut result = [0.0; 3];
        for (index, &free_index) in free.iter().enumerate() {
            result[free_index] = solution[index];
        }
        result
    })
}

fn solve_regularized(matrix: &[[f64; 3]; 3], rhs: [f64; 3], lambda: f64) -> Option<[f64; 3]> {
    let mut augmented = [[0.0; 4]; 3];
    for row in 0..3 {
        for column in 0..3 {
            augmented[row][column] = matrix[row][column];
        }
        augmented[row][row] += lambda;
        augmented[row][3] = rhs[row];
    }
    solve_augmented(&mut augmented, 3)
}

fn solve_augmented(augmented: &mut [[f64; 4]; 3], count: usize) -> Option<[f64; 3]> {
    let mut solution = [0.0; 3];
    for column in 0..count {
        let pivot = (column..count).max_by(|left, right| {
            augmented[*left][column]
                .abs()
                .total_cmp(&augmented[*right][column].abs())
        })?;
        if augmented[pivot][column] == 0.0 || !augmented[pivot][column].is_finite() {
            return None;
        }
        augmented.swap(column, pivot);
        let divisor = augmented[column][column];
        for value in augmented[column]
            .iter_mut()
            .skip(column)
            .take(count + 1 - column)
        {
            *value /= divisor;
        }
        let pivot_row = augmented[column];
        for (row_index, row) in augmented.iter_mut().enumerate().take(count) {
            if row_index == column {
                continue;
            }
            let factor = row[column];
            for (value, pivot_value) in row
                .iter_mut()
                .skip(column)
                .zip(pivot_row.iter().skip(column))
            {
                *value -= factor * pivot_value;
            }
        }
    }
    for index in 0..count {
        solution[index] = augmented[index][count];
    }
    solution
        .iter()
        .take(count)
        .all(|value| value.is_finite())
        .then_some(solution)
}

fn length_squared(value: [f32; 3]) -> f32 {
    dot(value, value)
}

fn dot(left: [f32; 3], right: [f32; 3]) -> f32 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn dot64(left: [f64; 3], right: [f64; 3]) -> f64 {
    left[0] * right[0] + left[1] * right[1] + left[2] * right[2]
}

fn add(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] + right[0], left[1] + right[1], left[2] + right[2]]
}

fn sub(left: [f32; 3], right: [f32; 3]) -> [f32; 3] {
    [left[0] - right[0], left[1] - right[1], left[2] - right[2]]
}

fn scale(value: [f32; 3], factor: f32) -> [f32; 3] {
    [value[0] * factor, value[1] * factor, value[2] * factor]
}

fn transform_point(basis: [[f32; 3]; 3], origin: [f32; 3], point: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|index| {
        origin[index]
            + basis[0][index] * point[0]
            + basis[1][index] * point[1]
            + basis[2][index] * point[2]
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn distance_squared(left: [f32; 3], right: [f32; 3]) -> f32 {
        let delta = sub(left, right);
        dot(delta, delta)
    }

    #[test]
    fn closest_points_cover_box_sphere_line_and_degenerate_line() {
        let box_shape = AudioZoneShape::Box {
            half_extents: [1.0, 2.0, 3.0],
        };
        assert_eq!(closest_point(&box_shape, [2.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        assert_eq!(closest_point(&box_shape, [0.5, 0.0, 0.0]), [0.5, 0.0, 0.0]);
        assert_eq!(closest_point(&box_shape, [1.0, 2.0, 0.0]), [1.0, 2.0, 0.0]);

        let sphere_shape = AudioZoneShape::Sphere { radius: 1.0 };
        assert_eq!(
            closest_point(&sphere_shape, [0.0, 0.0, 2.0]),
            [0.0, 0.0, 1.0]
        );
        assert_eq!(
            closest_point(&sphere_shape, [0.0, 0.0, 0.5]),
            [0.0, 0.0, 0.5]
        );
        assert_eq!(
            closest_point(&sphere_shape, [1.0, 0.0, 0.0]),
            [1.0, 0.0, 0.0]
        );

        let line_shape = AudioZoneShape::Line {
            start: [-1.0, 0.0, 0.0],
            end: [1.0, 0.0, 0.0],
        };
        assert_eq!(closest_point(&line_shape, [0.0, 2.0, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(closest_point(&line_shape, [0.0, 0.0, 0.0]), [0.0, 0.0, 0.0]);
        assert_eq!(closest_point(&line_shape, [2.0, 0.0, 0.0]), [1.0, 0.0, 0.0]);
        let point_shape = AudioZoneShape::Line {
            start: [2.0, 3.0, 4.0],
            end: [2.0, 3.0, 4.0],
        };
        assert_eq!(
            closest_point(&point_shape, [0.0, 0.0, 0.0]),
            [2.0, 3.0, 4.0]
        );
    }

    #[test]
    fn seeded_sampling_and_poisson_delays_are_reproducible() {
        let shape = AudioZoneShape::Sphere { radius: 3.0 };
        let mut left = ZoneRng::new(1234);
        let mut right = ZoneRng::new(1234);
        let left_values = (0..128)
            .map(|_| {
                (
                    left.exponential_delay(60.0),
                    sample_point(&shape, &mut left),
                )
            })
            .collect::<Vec<_>>();
        let right_values = (0..128)
            .map(|_| {
                (
                    right.exponential_delay(60.0),
                    sample_point(&shape, &mut right),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(left_values, right_values);
        assert!(
            left_values
                .iter()
                .all(|(_, point)| length_squared(*point) <= 9.0 + 1e-5)
        );
    }

    #[test]
    fn nearest_points_use_world_space_under_object_scale() {
        let basis = [[10.0, 0.0, 0.0], [9.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let box_shape = AudioZoneShape::Box {
            half_extents: [1.0; 3],
        };
        let closest = closest_point_world(
            &box_shape,
            basis,
            [0.0; 3],
            [15.0, 0.0, 0.0],
            Some([1.5, 0.0, 0.0]),
        );
        assert!(
            (closest[0] - 14.939024).abs() < 1e-4,
            "closest point: {closest:?}"
        );
        assert!(
            (closest[1] - 0.5487805).abs() < 1e-4,
            "closest point: {closest:?}"
        );

        let sphere_shape = AudioZoneShape::Sphere { radius: 1.0 };
        let sphere_basis = [[10.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let closest = closest_point_world(
            &sphere_shape,
            sphere_basis,
            [0.0; 3],
            [10.0, 0.5, 0.0],
            Some([1.0, 0.5, 0.0]),
        );
        assert!(closest[1] < 0.25, "closest point: {closest:?}");
        assert!(distance_squared(closest, [10.0, 0.5, 0.0]) < 0.25);

        let line_shape = AudioZoneShape::Line {
            start: [-1.0, 0.0, 0.0],
            end: [1.0, 1.0, 0.0],
        };
        let closest = closest_point_world(
            &line_shape,
            sphere_basis,
            [0.0; 3],
            [0.0, 1.0, 0.0],
            Some([0.0, 1.0, 0.0]),
        );
        assert!(
            (closest[0] - 0.0249377).abs() < 1e-5,
            "closest point: {closest:?}"
        );
        assert!(
            (closest[1] - 0.5012469).abs() < 1e-5,
            "closest point: {closest:?}"
        );
    }
}
