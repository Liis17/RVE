//! Геометрия лент кадра: полосы вдоль сплайнов (`spline_mesh`) и следы (`trail_renderer`).
//!
//! Лента строится из сечений, у каждого по две вершины: V равно 0 и 1 на кромках, U растёт вдоль
//! пути. Направление кромок выбрано так, что `side × tangent` совпадает с нормалью поверхности.

use engine_render::{
    MAX_RIBBON_VERTICES, MaterialId, RibbonDraw, RibbonFrame, RibbonGroup, RibbonVertex,
};
use engine_scene::{
    ObjectHandle, SplineComponent, SplineMeshComponent, TrailPoint, TrailRendererComponent,
    TrailSource, ViewOrigin, World, WorldPoint, catmull_rom_segment, segment_point, trail_alpha,
};
use glam::{Mat4, Vec3, Vec4};
use std::collections::HashMap;

/// Наибольшее число сечений ленты одного сплайна; длиннее — шаг увеличивается.
const MAX_SPLINE_SECTIONS: usize = 4096;
/// Наибольшее число частей кривой между соседними точками клинка.
const MAX_BLADE_PARTS: f64 = 8.0;
/// Косинус половины поворота, при котором скос ширины достигает двойного. Круче лента ставит
/// в вершине поворота два прямых сечения, и угол между ними закрывает клин.
const MIN_MITER_COSINE: f32 = 0.5;
/// Из U вычитается целое число таких блоков повторов: точность `f32` не падает, а сдвиг
/// остаётся целым и после умножения на дробный масштаб текстур материала.
const UV_BLOCK: f64 = 1000.0;

/// Материалы лент объекта. `None` у ленты с заданным `material` — материал ещё не загружен.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RibbonMaterials {
    pub spline_mesh: Option<MaterialId>,
    pub trail: Option<MaterialId>,
}

/// Ленты вида, готовые для [`engine_render::Frame::ribbons`].
#[derive(Clone, Debug, Default)]
pub struct RibbonGeometry {
    pub vertices: Vec<RibbonVertex>,
    pub indices: Vec<u32>,
    pub draws: Vec<RibbonDraw>,
}

impl RibbonGeometry {
    pub fn frame(&self) -> RibbonFrame<'_> {
        RibbonFrame {
            vertices: &self.vertices,
            indices: &self.indices,
            draws: &self.draws,
        }
    }
}

/// Строит ленты мира, общие для всех видов. Ленты сплайнов кэшируются, пока не изменились кривая,
/// настройки, точная позиция и матрица; камера в кэш не входит.
#[derive(Default)]
pub struct RibbonBuilder {
    splines: HashMap<ObjectHandle, CachedSpline>,
    limit_warned: bool,
}

struct CachedSpline {
    spline: SplineComponent,
    mesh: SplineMeshComponent,
    position: WorldPoint,
    /// Мировая матрица без переноса.
    matrix: Mat4,
    strip: Strip,
}

impl RibbonBuilder {
    /// Собирает ленты активных объектов. Следы читаются как есть: повторный вызов не добавляет
    /// точек.
    pub fn build(
        &mut self,
        world: &World,
        materials: impl Fn(ObjectHandle) -> RibbonMaterials,
    ) -> RibbonGeometry {
        let mut geometry = RibbonGeometry::default();
        self.splines.retain(|handle, _| {
            world
                .object(*handle)
                .is_some_and(|object| object.spline_mesh.is_some() && object.spline.is_some())
        });
        for object in world.objects() {
            let mesh = object
                .spline_mesh
                .as_ref()
                .filter(|mesh| mesh.visible)
                .zip(object.spline.as_ref());
            let trail = object
                .trail_renderer
                .as_ref()
                .filter(|_| !object.trail.points().is_empty());
            if mesh.is_none() && trail.is_none() {
                continue;
            }
            let ids = materials(object.handle);
            if let Some((mesh, spline)) = mesh
                && (mesh.material.is_none() || ids.spline_mesh.is_some())
                && world.active_in_hierarchy(object.handle) == Some(true)
                && let Some(mut matrix) = world.world_matrix(object.handle)
                && let Some(position) = world.world_point(object.handle)
            {
                matrix.w_axis = Vec4::W;
                let strip = self.spline_strip(object.handle, spline, mesh, position, matrix);
                let limited = strip.append(&mut geometry, ids.spline_mesh, RibbonGroup::Surface);
                self.warn_limit(limited, &object.id);
            }
            if let Some(settings) = trail
                && (settings.material.is_none() || ids.trail.is_some())
                && world.active_in_hierarchy(object.handle) == Some(true)
            {
                let strip = trail_strip(settings, object.trail.points(), world.trail_time());
                let group = match settings.source {
                    TrailSource::Points => RibbonGroup::Surface,
                    TrailSource::Blade => RibbonGroup::Blade,
                };
                let limited = strip.append(&mut geometry, ids.trail, group);
                self.warn_limit(limited, &object.id);
            }
        }
        geometry
    }

    fn warn_limit(&mut self, fits: bool, object: &str) {
        if !fits && !std::mem::replace(&mut self.limit_warned, true) {
            log::warn!(
                "лента объекта «{object}» не рисуется: вид превысил {MAX_RIBBON_VERTICES} вершин лент"
            );
        }
    }

    fn spline_strip(
        &mut self,
        handle: ObjectHandle,
        spline: &SplineComponent,
        mesh: &SplineMeshComponent,
        position: WorldPoint,
        matrix: Mat4,
    ) -> &Strip {
        let fresh = self.splines.get(&handle).is_some_and(|cached| {
            cached.position == position
                && cached.matrix == matrix
                && cached.mesh == *mesh
                && cached.spline == *spline
        });
        if !fresh {
            let strip = Strip {
                position,
                ..spline_strip(spline, mesh, matrix)
            };
            self.splines.insert(
                handle,
                CachedSpline {
                    spline: spline.clone(),
                    mesh: mesh.clone(),
                    position,
                    matrix,
                    strip,
                },
            );
        }
        &self.splines[&handle].strip
    }
}

/// Геометрия одной ленты со своими индексами.
#[derive(Debug, Default)]
struct Strip {
    /// Точная опора: вершины отсчитываются от неё.
    position: WorldPoint,
    vertices: Vec<RibbonVertex>,
    indices: Vec<u32>,
}

/// Готовое сечение: кромки V = 0 и V = 1, направление пути и нормаль.
struct Section {
    edges: [Vec3; 2],
    tangent: Vec3,
    normal: Vec3,
    u: f32,
    alpha: f32,
}

impl Strip {
    /// Добавляет сечения одного непрерывного участка; с прежними участками они не соединяются.
    fn push(&mut self, sections: &[Section], color: [f32; 4]) {
        if sections.len() < 2 {
            return;
        }
        let first = self.vertices.len() as u32;
        let [red, green, blue, alpha] = color;
        for section in sections {
            let color = [red, green, blue, alpha * section.alpha];
            for (edge, v) in section.edges.into_iter().zip([0.0, 1.0]) {
                self.vertices.push(RibbonVertex {
                    position: edge.to_array(),
                    normal: section.normal.to_array(),
                    uv: [section.u, v],
                    // Кромки и нормаль согласованы, поэтому `cross(N, T)` всегда смотрит к V = 0.
                    tangent: section.tangent.extend(1.0).to_array(),
                    color,
                });
            }
        }
        for index in 0..sections.len() as u32 - 1 {
            let corner = first + index * 2;
            self.indices.extend([
                corner,
                corner + 1,
                corner + 2,
                corner + 1,
                corner + 3,
                corner + 2,
            ]);
        }
    }

    /// Копирует ленту в кадр. `false` — лента не поместилась и пропущена целиком.
    fn append(
        &self,
        geometry: &mut RibbonGeometry,
        material: Option<MaterialId>,
        group: RibbonGroup,
    ) -> bool {
        if self.indices.is_empty() {
            return true;
        }
        if geometry.vertices.len() + self.vertices.len() > MAX_RIBBON_VERTICES {
            return false;
        }
        let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
        for vertex in &self.vertices {
            let position = Vec3::from_array(vertex.position);
            low = low.min(position);
            high = high.max(position);
        }
        let center = low * 0.5 + high * 0.5;
        let finite = self.vertices.iter().all(|vertex| {
            let vectors = [vertex.position, vertex.normal];
            vectors.iter().flatten().all(|value| value.is_finite()) && vertex.uv[0].is_finite()
        });
        // Лента на краю диапазона f32 не рисуется, но кадр остаётся верным.
        if !finite || !center.is_finite() {
            return true;
        }
        let base = geometry.vertices.len() as u32;
        let first_index = geometry.indices.len() as u32;
        geometry.vertices.extend_from_slice(&self.vertices);
        geometry
            .indices
            .extend(self.indices.iter().map(|index| base + index));
        geometry.draws.push(RibbonDraw {
            material,
            first_index,
            index_count: self.indices.len() as u32,
            first_vertex: base,
            vertex_count: self.vertices.len() as u32,
            position: self.position,
            group,
            center: center.to_array(),
        });
        true
    }
}

fn spline_strip(spline: &SplineComponent, mesh: &SplineMeshComponent, matrix: Mat4) -> Strip {
    let mut strip = Strip::default();
    let sections = match spline.tessellate(matrix, mesh.segment_length, MAX_SPLINE_SECTIONS) {
        Ok(sections) => sections,
        Err(error) => {
            log::warn!("spline_mesh не рисуется: {error}");
            return strip;
        }
    };
    let total = sections.last().map_or(0.0, |section| section.distance);
    if total <= 0.0 {
        return strip;
    }
    let closed = spline.is_closed();
    // Замкнутая лента получает целое число повторов: на стыке нет скачка.
    let stretched = mesh.tile_length == 0.0 && !closed;
    let repeats = match f64::from(mesh.tile_length) {
        0.0 => 1.0,
        tile if closed => (total / tile).round().max(1.0),
        tile => total / tile,
    };
    let up = matrix.y_axis.truncate().normalize_or(Vec3::Y);
    let points = sections
        .iter()
        .map(|section| PathPoint {
            position: section.position,
            normal: up,
            u: if stretched {
                stretched_u(section.distance / total)
            } else {
                (section.distance / total * repeats) as f32
            },
            alpha: 1.0,
        })
        .collect::<Vec<_>>();
    strip.push(&flat_sections(&points, mesh.width, closed), mesh.color);
    strip
}

/// Точка следа от опоры ленты.
struct AnchoredPoint {
    edges: [Vec3; 2],
    normal: Vec3,
    distance: f64,
    born: f64,
    section: u32,
}

/// Вектор от `from` до `to`; у непредставимых точек остаются только метры.
fn between(from: WorldPoint, to: WorldPoint) -> Vec3 {
    let relative = from
        .exact()
        .and_then(|from| to.relative_to(ViewOrigin::Relative(from)))
        .unwrap_or_else(|| {
            let (from, to) = (from.to_meters(), to.to_meters());
            std::array::from_fn(|axis| to[axis] - from[axis])
        });
    Vec3::from_array(relative.map(|meters| meters as f32))
}

fn trail_strip(
    settings: &TrailRendererComponent,
    points: &std::collections::VecDeque<TrailPoint>,
    now: f64,
) -> Strip {
    let mut strip = Strip::default();
    let Some(first) = points.front() else {
        return strip;
    };
    strip.position = first.edges[0];
    let points = points
        .iter()
        .map(|point| AnchoredPoint {
            edges: point.edges.map(|edge| between(strip.position, edge)),
            normal: point.normal,
            distance: point.distance,
            born: point.born,
            section: point.section,
        })
        .collect::<Vec<_>>();
    for points in points.chunk_by(|left, right| left.section == right.section) {
        let sections = match settings.source {
            TrailSource::Points => {
                let path = points
                    .iter()
                    .map(|point| PathPoint {
                        position: point.edges[0] + point.normal * settings.surface_offset,
                        normal: point.normal,
                        u: trail_u(settings, points, point.distance),
                        alpha: trail_alpha(settings, now - point.born),
                    })
                    .collect::<Vec<_>>();
                flat_sections(&path, settings.width, false)
            }
            TrailSource::Blade => blade_sections(settings, points, now),
        };
        strip.push(&sections, settings.color);
    }
    strip
}

/// U растянутой текстуры для доли длины `part`. Отступ от краёв не даёт фильтрации с повтором
/// подмешать противоположный край.
fn stretched_u(part: f64) -> f32 {
    const INSET: f64 = 1.0 / 64.0;
    (INSET + part * (1.0 - 2.0 * INSET)) as f32
}

/// U точки на пройденном пути `distance`. При `tile_length = 0` текстура растянута на участок от
/// старого конца к новому.
fn trail_u(settings: &TrailRendererComponent, points: &[AnchoredPoint], distance: f64) -> f32 {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return 0.0;
    };
    let tile = f64::from(settings.tile_length);
    if tile > 0.0 {
        let block = tile * UV_BLOCK;
        let start = (first.distance / block).floor() * block;
        ((distance - start) / tile) as f32
    } else {
        let length = last.distance - first.distance;
        if length > 0.0 {
            stretched_u((distance - first.distance) / length)
        } else {
            0.0
        }
    }
}

/// Точка плоской ленты: середина сечения и нормаль поверхности.
struct PathPoint {
    position: Vec3,
    normal: Vec3,
    u: f32,
    alpha: f32,
}

/// Направление кромки V = 1: горизонталь поверхности поперёк пути. `None`, если путь идёт вдоль
/// нормали.
fn side(direction: Vec3, normal: Vec3) -> Option<Vec3> {
    let side = direction.cross(normal);
    // Направление и нормаль единичные: длина равна синусу угла между ними.
    (side.length_squared() > 1e-6).then(|| side.normalize())
}

/// Сечения ленты ширины `width` на поверхности. На поворотах кромки сходятся под скос; совпавшие
/// точки и путь вдоль нормали берут прежнее направление.
fn flat_sections(points: &[PathPoint], width: f32, closed: bool) -> Vec<Section> {
    let steps = points
        .windows(2)
        .map(|pair| direction(pair[0].position, pair[1].position))
        .collect::<Vec<_>>();
    let Some(first_step) = steps.iter().flatten().next().copied() else {
        return Vec::new();
    };
    let last_step = steps.iter().flatten().next_back().copied();
    // Ближайший определённый шаг после каждой точки.
    let mut after = vec![closed.then_some(first_step); points.len()];
    for index in (0..steps.len()).rev() {
        after[index] = steps[index].or(after[index + 1]);
    }
    let mut previous_side = points
        .iter()
        .zip(&after)
        .find_map(|(point, step)| side((*step)?, point.normal))
        .unwrap_or_else(|| first_step.any_orthonormal_vector());
    let mut before = if closed { last_step } else { None };
    let mut sections = Vec::with_capacity(points.len() + 2);
    for (index, point) in points.iter().enumerate() {
        if let Some(step) = index.checked_sub(1).and_then(|index| steps[index]) {
            before = Some(step);
        }
        let tangent = match (before, after[index]) {
            (Some(before), Some(after)) => (before + after).normalize_or(after),
            (before, after) => before.or(after).unwrap_or(first_step),
        };
        let mut push = |side: Vec3, scale: f32, tangent: Vec3| {
            let half = side * (width * 0.5 * scale);
            sections.push(Section {
                edges: [point.position - half, point.position + half],
                tangent,
                normal: side.cross(tangent).normalize_or(point.normal),
                u: point.u,
                alpha: point.alpha,
            });
        };
        let sides = [before, after[index]].map(|step| side(step?, point.normal));
        match sides {
            [Some(left), Some(right)] => {
                let miter = (left + right).normalize_or(left);
                let cosine = miter.dot(right);
                if cosine >= MIN_MITER_COSINE {
                    push(miter, 1.0 / cosine, tangent);
                } else {
                    push(left, 1.0, before.unwrap_or(tangent));
                    push(right, 1.0, after[index].unwrap_or(tangent));
                }
                previous_side = right;
            }
            [Some(side), None] | [None, Some(side)] => {
                push(side, 1.0, tangent);
                previous_side = side;
            }
            [None, None] => push(previous_side, 1.0, tangent),
        }
    }
    sections
}

/// Сечения дуги клинка: каждая кромка идёт по centripetal Catmull-Rom через свои точки.
fn blade_sections(
    settings: &TrailRendererComponent,
    points: &[AnchoredPoint],
    now: f64,
) -> Vec<Section> {
    let mut samples = Vec::with_capacity(points.len() * 2);
    let sample = |edges, point: &AnchoredPoint, next: &AnchoredPoint, share: f64| {
        let mix = |from: f64, to: f64| from + (to - from) * share;
        PathSample {
            edges,
            u: trail_u(settings, points, mix(point.distance, next.distance)),
            alpha: trail_alpha(settings, now - mix(point.born, next.born)),
        }
    };
    for index in 0..points.len().saturating_sub(1) {
        let (point, next) = (&points[index], &points[index + 1]);
        let parts = ((next.distance - point.distance) / f64::from(settings.min_distance))
            .ceil()
            .clamp(1.0, MAX_BLADE_PARTS) as usize;
        let curves = [0, 1].map(|edge| {
            let position = |index: usize| points.get(index).map(|p| p.edges[edge].as_dvec3());
            catmull_rom_segment(
                index.checked_sub(1).and_then(position),
                point.edges[edge].as_dvec3(),
                next.edges[edge].as_dvec3(),
                position(index + 2),
            )
        });
        samples.push(sample(point.edges, point, next, 0.0));
        for part in 1..parts {
            let share = part as f64 / parts as f64;
            let edges = curves.map(|curve| segment_point(&curve, share).as_vec3());
            samples.push(sample(edges, point, next, share));
        }
    }
    if let Some(last) = points.last() {
        samples.push(sample(last.edges, last, last, 0.0));
    }
    oriented(&samples)
}

/// Сечение дуги до вычисления нормали.
struct PathSample {
    edges: [Vec3; 2],
    u: f32,
    alpha: f32,
}

/// Направление и нормаль сечений дуги по более быстрой кромке. Без движения или при движении
/// вдоль клинка сечение берёт прежние значения. Если кромки идут навстречу, как у посоха вокруг
/// середины, какая из них быстрее — случайность, поэтому сторона нормали держится прежней.
fn oriented(samples: &[PathSample]) -> Vec<Section> {
    let basis = |index: usize, last: Option<Vec3>| {
        let sample = &samples[index];
        let before = &samples[index.saturating_sub(1)];
        let after = &samples[(index + 1).min(samples.len() - 1)];
        let [start, end] = [0, 1].map(|edge| after.edges[edge] - before.edges[edge]);
        let faster = if start.length_squared() > end.length_squared() {
            start
        } else {
            end
        };
        let tangent = faster.try_normalize()?;
        let blade = direction(sample.edges[0], sample.edges[1])?;
        let normal = blade.cross(tangent);
        let normal = (normal.length_squared() > 1e-6).then(|| normal.normalize())?;
        let flipped = start.dot(end) < 0.0 && last.is_some_and(|last| last.dot(normal) < 0.0);
        Some(if flipped {
            (-tangent, -normal)
        } else {
            (tangent, normal)
        })
    };
    let Some(mut previous) = (0..samples.len()).find_map(|index| basis(index, None)) else {
        return Vec::new();
    };
    samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            previous = basis(index, Some(previous.1)).unwrap_or(previous);
            Section {
                edges: sample.edges,
                tangent: previous.0,
                normal: previous.1,
                u: sample.u,
                alpha: sample.alpha,
            }
        })
        .collect()
}

/// Единичное направление; `None` для совпавших и неразличимо близких точек.
fn direction(from: Vec3, to: Vec3) -> Option<Vec3> {
    (to - from).try_normalize()
}

#[cfg(test)]
mod tests;
