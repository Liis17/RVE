//! Мировые координаты в метрах с независимыми секторами по осям XYZ.

const SECTOR: f64 = 1024.0;
const HALF: f64 = SECTOR / 2.0;
const LAST_OFFSET: f32 = (HALF as f32).next_down();
const ROUND_UP_THRESHOLD: f64 = (LAST_OFFSET as f64 + HALF) / 2.0;
const SPAN: f64 = (u32::MAX as f64 + 1.0) * SECTOR;

/// Точка мира. По каждой оси центр сектора `i32` находится на отметке
/// `сектор × 1024` м, локальное смещение `f32` лежит в [−512, 512) м.
/// Сектор не зависит от разбиения тирейна на чанки.
///
/// Ввод в метрах и перенос возвращают `None` для всей точки, если хотя бы
/// одна компонента не конечна, результат выходит за пределы мира или
/// округление смещения потребовало бы перехода за последний сектор.
/// Каждый перенос заново округляет смещение до `f32`.
///
/// ```
/// use engine_core::position::WorldPosition;
///
/// let origin = WorldPosition::from_meters([511.75, -512.0, 0.0]).unwrap();
/// let point = origin.translated([0.25, 0.0, -2.0]).unwrap();
/// assert_eq!(point.parts(), ([1, 0, 0], [-512.0, -512.0, -2.0]));
/// assert_eq!(point.relative_to(origin), [0.25, 0.0, -2.0]);
/// assert_eq!(origin.relative_to(point), [-0.25, 0.0, 2.0]);
/// assert!(point.translated([0.0, f64::INFINITY, 0.0]).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldPosition {
    sector: [i32; 3],
    offset: [f32; 3],
}

impl WorldPosition {
    /// Разбивает мировые метры на сектора и смещения. Допустимые границы
    /// по каждой оси до округления — [`i32::MIN × 1024 − 512`, `i32::MAX × 1024 + 512`).
    pub fn from_meters(meters: [f64; 3]) -> Option<Self> {
        Self {
            sector: [0; 3],
            offset: [0.0; 3],
        }
        .translated(meters)
    }

    /// Принимает канонические части без нормализации. Возвращает `None`,
    /// если хотя бы одно смещение вне [−512, 512) м или равно NaN.
    pub fn from_parts(sector: [i32; 3], offset: [f32; 3]) -> Option<Self> {
        offset
            .iter()
            .all(|&v| (-HALF..HALF).contains(&f64::from(v)))
            .then_some(Self { sector, offset })
    }

    /// Возвращает номера секторов и смещения в метрах для точного восстановления.
    pub fn parts(self) -> ([i32; 3], [f32; 3]) {
        (self.sector, self.offset)
    }

    /// Возвращает абсолютные метры. На краях мира `f64` может потерять часть
    /// смещения и даже округлить позицию до исключённой верхней границы.
    /// Тогда [`Self::from_meters`] вернёт `None`. Для точного обмена служит [`Self::parts`].
    pub fn to_meters(self) -> [f64; 3] {
        std::array::from_fn(|i| f64::from(self.sector[i]) * SECTOR + f64::from(self.offset[i]))
    }

    /// Переносит точку на `delta` метров. При ошибке на любой оси возвращает `None`.
    pub fn translated(mut self, delta: [f64; 3]) -> Option<Self> {
        for (i, distance) in delta.into_iter().enumerate() {
            if !distance.is_finite() || distance.abs() >= SPAN {
                return None;
            }

            // Остаток сохраняет знак и малые отрицательные сдвиги около нуля.
            let whole = (distance / SECTOR).trunc();
            let remainder = distance - whole * SECTOR;
            let mut sector = i64::from(self.sector[i]) + whole as i64;
            let offset = f64::from(self.offset[i]);
            let sum = offset + remainder;
            let mut local = sum;

            // Сумма может округлиться до −512 даже при выходе за нижнюю границу.
            // Вычитание большего по модулю отрицательного слагаемого из −512
            // вблизи границы точно, поэтому сравниваем второе с оставшимся запасом.
            if offset.max(remainder) < -HALF - offset.min(remainder) {
                sector -= 1;
                local += SECTOR;
            } else if local >= HALF {
                sector += 1;
                local -= SECTOR;
            }

            // Проверяем индекс и до округления, и после возможного переноса.
            self.sector[i] = i32::try_from(sector).ok()?;
            // На пороге округления к +512 сумма в f64 могла округлиться вверх.
            // Вычитание большего по модулю слагаемого из исходной суммы точно
            // и выявляет потерю даже после перехода в предыдущий сектор.
            self.offset[i] = if local == ROUND_UP_THRESHOLD
                && (offset < sum - remainder || remainder < sum - offset)
            {
                LAST_OFFSET
            } else {
                local as f32
            };
            if self.offset[i] == HALF as f32 {
                self.sector[i] = self.sector[i].checked_add(1)?;
                self.offset[i] = -HALF as f32;
            }
        }
        Some(self)
    }

    /// Возвращает вектор `self − origin` в метрах без вычитания абсолютных координат.
    pub fn relative_to(self, origin: Self) -> [f64; 3] {
        std::array::from_fn(|i| {
            let sectors = i64::from(self.sector[i]) - i64::from(origin.sector[i]);
            let local = f64::from(self.offset[i]) - f64::from(origin.offset[i]);
            sectors as f64 * SECTOR + local
        })
    }
}

/// Точка отсчёта координат одного вида камеры. `f32` внутри вида отсчитываются от неё, поэтому
/// рядом с глазом сохраняют точность на любом удалении от начала мира.
///
/// `Absolute` — прежние мировые координаты `f32` для вида, позиция камеры которого не
/// представима в [`WorldPosition`]. `Relative` с нулевым сектором — другой режим: в нём
/// непредставимых объектов нет.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ViewOrigin {
    #[default]
    Absolute,
    Relative(WorldPosition),
}

impl ViewOrigin {
    /// Центр сектора точки: сама точка лежит в [−512, 512) м от него по каждой оси.
    pub fn around(position: WorldPosition) -> Self {
        Self::Relative(WorldPosition {
            offset: [0.0; 3],
            ..position
        })
    }

    /// Мировые метры точки отсчёта. У центра сектора они целые и в `f64` точные.
    pub fn to_meters(self) -> [f64; 3] {
        match self {
            Self::Absolute => [0.0; 3],
            Self::Relative(origin) => origin.to_meters(),
        }
    }

    /// Вектор `self − previous` в метрах; `None`, если режимы разные и координаты несравнимы.
    pub fn offset_from(self, previous: Self) -> Option<[f64; 3]> {
        match (self, previous) {
            (Self::Absolute, Self::Absolute) => Some([0.0; 3]),
            (Self::Relative(now), Self::Relative(previous)) => Some(now.relative_to(previous)),
            _ => None,
        }
    }
}

/// Мировое размещение для отрисовки: точная позиция либо прежние метры `f32`, которые
/// в [`WorldPosition`] не представимы.
///
/// ```
/// use engine_core::position::{ViewOrigin, WorldPoint, WorldPosition};
///
/// let eye = WorldPosition::from_meters([10_000_000.0, 0.0, 0.0]).unwrap();
/// let point = WorldPoint::Exact(eye.translated([0.01, 0.0, 0.0]).unwrap());
/// let origin = ViewOrigin::around(eye);
/// let [x, ..] = point.in_view(origin).unwrap();
/// let [eye_x, ..] = WorldPoint::Exact(eye).in_view(origin).unwrap();
/// assert!((x - eye_x - 0.01).abs() < 1e-4);
/// assert!(WorldPoint::from_meters([1e20, 0.0, 0.0]).in_view(origin).is_none());
/// ```
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WorldPoint {
    Exact(WorldPosition),
    Meters([f32; 3]),
}

impl Default for WorldPoint {
    fn default() -> Self {
        Self::from_meters([0.0; 3])
    }
}

impl WorldPoint {
    /// Точка по метрам `f32`; представимое значение становится точным без изменения.
    pub fn from_meters(meters: [f32; 3]) -> Self {
        WorldPosition::from_meters(meters.map(f64::from)).map_or(Self::Meters(meters), Self::Exact)
    }

    /// Точка по координатам внутри вида.
    pub fn from_view(origin: ViewOrigin, local: [f32; 3]) -> Self {
        match origin {
            ViewOrigin::Absolute => Self::from_meters(local),
            ViewOrigin::Relative(origin) => Self::Exact(origin).translated(local.map(f64::from)),
        }
    }

    pub fn exact(self) -> Option<WorldPosition> {
        match self {
            Self::Exact(position) => Some(position),
            Self::Meters(_) => None,
        }
    }

    /// Мировые метры, на больших расстояниях `f64` округляет доли миллиметра.
    pub fn to_meters(self) -> [f64; 3] {
        match self {
            Self::Exact(position) => position.to_meters(),
            Self::Meters(meters) => meters.map(f64::from),
        }
    }

    /// Вектор от точки отсчёта в метрах. `None` — точка не представима в точном виде.
    pub fn relative_to(self, origin: ViewOrigin) -> Option<[f64; 3]> {
        match (self, origin) {
            (_, ViewOrigin::Absolute) => Some(self.to_meters()),
            (Self::Exact(position), ViewOrigin::Relative(origin)) => {
                Some(position.relative_to(origin))
            }
            (Self::Meters(_), ViewOrigin::Relative(_)) => None,
        }
    }

    /// Координаты внутри вида: разность считается точно и округляется до `f32` один раз.
    pub fn in_view(self, origin: ViewOrigin) -> Option<[f32; 3]> {
        self.relative_to(origin)
            .map(|meters| meters.map(|meters| meters as f32))
    }

    /// Точка, перенесённая на `delta` метров.
    #[must_use]
    pub fn translated(self, delta: [f64; 3]) -> Self {
        if let Self::Exact(position) = self
            && let Some(moved) = position.translated(delta)
        {
            return Self::Exact(moved);
        }
        let from = self.to_meters();
        Self::Meters(std::array::from_fn(|i| (from[i] + delta[i]) as f32))
    }
}

#[cfg(test)]
mod tests {
    use super::{ViewOrigin, WorldPoint, WorldPosition};

    const LAST: f32 = 512.0_f32.next_down();
    const MIN_METERS: f64 = i32::MIN as f64 * 1024.0 - 512.0;
    const END_METERS: f64 = i32::MAX as f64 * 1024.0 + 512.0;
    const TRAVEL: f64 = 4_294_967_295.0 * 1024.0;

    #[test]
    fn canonical_boundaries_and_neighbors() {
        for (meters, sector, offset) in [
            (0.0, 0, 0.0),
            (f64::from(-512.0_f32.next_up()), -1, LAST.next_down()),
            ((-512.0_f64).next_down(), 0, -512.0),
            (-512.0, 0, -512.0),
            ((-512.0_f64).next_up(), 0, -512.0),
            (f64::from(-LAST), 0, -LAST),
            (f64::from(LAST), 0, LAST),
            (512.0_f64.next_down(), 1, -512.0),
            (512.0, 1, -512.0),
            (512.0_f64.next_up(), 1, -512.0),
            (f64::from(512.0_f32.next_up()), 1, -LAST.next_down()),
        ] {
            let point = WorldPosition::from_meters([meters, -2.5, 3.75]).unwrap();
            assert_eq!(point.parts(), ([sector, 0, 0], [offset, -2.5, 3.75]));
            let (sectors, offsets) = point.parts();
            assert_eq!(WorldPosition::from_parts(sectors, offsets), Some(point));
            assert_eq!(point.translated([0.0; 3]), Some(point));
        }
    }

    #[test]
    fn rounding_threshold_at_the_last_sector() {
        let point = WorldPosition::from_parts([i32::MAX, 0, 0], [LAST, 0.0, 0.0]).unwrap();
        let mid = 0.000_015_258_789_062_5_f64;
        assert_eq!(point.translated([mid.next_down(), 0.0, 0.0]), Some(point));
        assert_eq!(point.translated([mid, 0.0, 0.0]), None);
        assert_eq!(point.translated([mid.next_up(), 0.0, 0.0]), None);

        let near_center =
            WorldPosition::from_parts([i32::MAX, 0, 0], [-1.0e-15, 0.0, 0.0]).unwrap();
        assert_eq!(near_center.translated([512.0 - mid, 0.0, 0.0]), Some(point));
    }

    #[test]
    fn rounding_threshold_from_both_sides_of_a_sector_boundary() {
        let before = WorldPosition::from_parts([0; 3], [LAST, 2.5, -3.0]).unwrap();
        let boundary = WorldPosition::from_parts([1, 0, 0], [-512.0, 2.5, -3.0]).unwrap();
        let mid = 0.000_015_258_789_062_5_f64;
        for (point, shift) in [(boundary, -mid), (before, mid)] {
            assert_eq!(
                point.translated([shift.next_down(), 0.0, 0.0]),
                Some(before)
            );
            assert_eq!(point.translated([shift, 0.0, 0.0]), Some(boundary));
            assert_eq!(
                point.translated([shift.next_up(), 0.0, 0.0]),
                Some(boundary)
            );
        }
    }

    #[test]
    fn crosses_one_or_many_sectors_in_both_directions() {
        let start = WorldPosition::from_meters([511.75, -512.0, 0.0]).unwrap();
        let delta = [0.5, -0.5, 10_240.25];
        let end = start.translated(delta).unwrap();
        assert_eq!(end.parts(), ([1, -1, 10], [-511.75, 511.5, 0.25]));
        assert_eq!(end.relative_to(start), delta);
        let reverse = delta.map(|v| -v);
        assert_eq!(start.relative_to(end), reverse);
        assert_eq!(end.translated(reverse), Some(start));
    }

    #[test]
    fn rejects_invalid_components_and_overflow_on_each_axis() {
        let point = WorldPosition::from_parts([1, 2, 3], [1.0, 2.0, 3.0]).unwrap();
        for axis in 0..3 {
            for bad in [
                f32::NAN,
                f32::INFINITY,
                f32::NEG_INFINITY,
                -512.0_f32.next_up(),
                512.0,
            ] {
                let mut offset = [0.0; 3];
                offset[axis] = bad;
                assert!(WorldPosition::from_parts([0; 3], offset).is_none());
            }
            for bad in [
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::MAX,
                f64::MIN,
                MIN_METERS.next_down(),
                END_METERS,
            ] {
                let mut meters = [2.0; 3];
                meters[axis] = bad;
                assert!(WorldPosition::from_meters(meters).is_none());
                let origin = WorldPosition::from_meters([0.0; 3]).unwrap();
                assert!(origin.translated(meters).is_none());
            }
            for (sector, offset, delta) in [
                (i32::MIN, -512.0, -0.000_001),
                (i32::MIN, -512.0, -f64::EPSILON),
                (i32::MIN, -1.0e-15, -512.0),
                (i32::MAX, LAST, 0.000_02),
                (i32::MAX, LAST, 1.0),
            ] {
                let (mut sectors, mut offsets) = point.parts();
                sectors[axis] = sector;
                offsets[axis] = offset;
                let edge = WorldPosition::from_parts(sectors, offsets).unwrap();
                let mut shift = [123.0; 3];
                shift[axis] = delta;
                assert!(edge.translated(shift).is_none());
                assert_eq!(edge.parts(), (sectors, offsets));
            }
        }
    }

    #[test]
    fn lower_limit_allows_inward_motion_and_rejects_any_outward_motion() {
        let min = WorldPosition::from_meters([MIN_METERS, 13.5, -7.0]).unwrap();
        assert_eq!(min.parts(), ([i32::MIN, 0, 0], [-512.0, 13.5, -7.0]));
        assert_eq!(min.translated([-0.000_001, 0.0, 0.0]), None);
        assert_eq!(min.translated([0.000_001, 0.0, 0.0]), Some(min));
        let inside = min.translated([0.25, 0.0, 0.0]).unwrap();
        assert_eq!(inside.relative_to(min), [0.25, 0.0, 0.0]);
        let far = WorldPosition::from_parts([i32::MAX, 0, 0], [0.25, 13.5, -7.0]).unwrap();
        assert_eq!(far.relative_to(min), [TRAVEL + 512.25, 0.0, 0.0]);
        assert_eq!(min.relative_to(far), [-TRAVEL - 512.25, 0.0, 0.0]);
        assert_eq!(far.translated(min.relative_to(far)), Some(min));
    }

    #[test]
    fn only_parts_round_trip_exactly_at_the_upper_limit() {
        let point = WorldPosition::from_parts([i32::MAX, -3, 5], [LAST, 3.25, -2.0]).unwrap();
        let meters = point.to_meters();
        assert_eq!(meters, [END_METERS, -3068.75, 5118.0]);
        assert_eq!(WorldPosition::from_meters(meters), None);
        let (sectors, offsets) = point.parts();
        assert_eq!(WorldPosition::from_parts(sectors, offsets), Some(point));
        assert!(WorldPosition::from_meters([END_METERS.next_down(); 3]).is_some());
    }

    #[test]
    fn full_sector_span_preserves_offset_bits_in_both_directions() {
        for offset in [LAST, -LAST] {
            let offsets = [offset, -3.25, 7.5];
            let min = WorldPosition::from_parts([i32::MIN, 2, -1], offsets).unwrap();
            let max = WorldPosition::from_parts([i32::MAX, 2, -1], offsets).unwrap();
            for (start, end, distance) in [(min, max, TRAVEL), (max, min, -TRAVEL)] {
                let shift = [distance, 0.0, 0.0];
                let moved = start.translated(shift).unwrap();
                assert_eq!(moved, end);
                assert_eq!(moved.parts().1.map(f32::to_bits), offsets.map(f32::to_bits));
                assert_eq!(end.relative_to(start), shift);
            }
        }
    }

    #[test]
    fn tiny_negative_shift_survives_at_an_extreme_sector() {
        let start = WorldPosition::from_parts([i32::MAX; 3], [0.0; 3]).unwrap();
        let shift = [-1.0e-15, -0.000_001, 0.000_001];
        let end = start.translated(shift).unwrap();
        assert_eq!(end.to_meters(), start.to_meters());
        assert_eq!(end.relative_to(start), shift.map(|v| f64::from(v as f32)));
    }

    fn assert_close(actual: [f64; 3], expected: [f64; 3], tolerance: f64) {
        for (value, reference) in actual.into_iter().zip(expected) {
            assert!(
                (value - reference).abs() <= tolerance,
                "{value} vs {reference}"
            );
        }
    }

    #[test]
    fn centimeter_motion_at_world_scale_and_across_nearest_boundaries() {
        for center in [0.0, 10_000_000.0, -10_000_000.0] {
            for fraction in [0.0, 0.123_456, -0.987_654, 127.765_432, -255.123_457] {
                check_centimeter_motion(center + fraction);
            }
        }
        for boundary in [-9_999_872.0, -512.0, 512.0, 9_999_872.0] {
            check_centimeter_motion(boundary - 0.005);
            check_centimeter_motion(boundary + 0.005);
        }
        for far in [-10_000_000.0, 10_000_000.0] {
            for step in [-0.01, 0.01] {
                assert_eq!(far as f32, (far + step) as f32);
            }
        }
    }

    fn check_centimeter_motion(meters: f64) {
        let start = WorldPosition::from_meters([meters; 3]).unwrap();
        assert_close(start.to_meters(), [meters; 3], 0.000_02);
        for step in [-0.01, 0.01] {
            let expected = [meters + step; 3];
            let end = WorldPosition::from_meters(expected).unwrap();
            assert_close(end.to_meters(), expected, 0.000_02);
            assert_close(end.relative_to(start), [step; 3], 0.000_04);
            let moved = start.translated([step; 3]).unwrap();
            assert_close(moved.to_meters(), expected, 0.000_04);
            assert_close(moved.relative_to(start), [step; 3], 0.000_04);
        }
    }

    #[test]
    fn view_origin_is_the_sector_center_and_differs_from_the_absolute_mode() {
        let eye = WorldPosition::from_parts([-9766, 0, 9765], [511.5, -512.0, 3.25]).unwrap();
        let origin = ViewOrigin::around(eye);
        assert_eq!(
            WorldPoint::Exact(eye).in_view(origin),
            Some([511.5, -512.0, 3.25])
        );
        let next = ViewOrigin::around(eye.translated([1.0, 0.0, 0.0]).unwrap());
        assert_eq!(next.offset_from(origin), Some([1024.0, 0.0, 0.0]));

        let zero = ViewOrigin::around(WorldPosition::from_meters([1.0; 3]).unwrap());
        assert_eq!(zero.to_meters(), ViewOrigin::Absolute.to_meters());
        assert_eq!(zero.offset_from(ViewOrigin::Absolute), None);
        assert_eq!(
            ViewOrigin::Absolute.offset_from(ViewOrigin::Absolute),
            Some([0.0; 3])
        );

        // Крайние сектора: абсолютные метры здесь уже не восстанавливают точку.
        let edge = WorldPosition::from_parts([i32::MAX; 3], [LAST; 3]).unwrap();
        assert_eq!(
            WorldPoint::Exact(edge).in_view(ViewOrigin::around(edge)),
            Some([LAST; 3])
        );
    }

    #[test]
    fn world_point_keeps_representable_meters_bitwise_and_never_enters_an_exact_view_otherwise() {
        for value in [
            0.0,
            1e-10,
            600.1,
            -511.999_97,
            1_023.999_9,
            1e7,
            -2.1e12_f32,
        ] {
            let point = WorldPoint::from_meters([value; 3]);
            assert!(point.exact().is_some());
            assert_eq!(point.in_view(ViewOrigin::Absolute), Some([value; 3]));
        }
        let far = WorldPoint::from_meters([1e20, 0.0, 0.0]);
        assert_eq!(far.in_view(ViewOrigin::Absolute), Some([1e20, 0.0, 0.0]));
        let origin = ViewOrigin::around(WorldPosition::from_meters([0.0; 3]).unwrap());
        assert_eq!(far.in_view(origin), None);
        let edge = WorldPoint::Exact(WorldPosition::from_parts([i32::MAX; 3], [LAST; 3]).unwrap());
        assert_eq!(edge.translated([1.0, 0.0, 0.0]).exact(), None);
        assert_eq!(
            WorldPoint::from_view(origin, [0.5, 1.0, -600.0]),
            WorldPoint::from_meters([0.5, 1.0, -600.0])
        );
    }
}
