//! Поиск пути по плиткам: граф входов, уточнение внутри плиток и общая воронка через швы.
//!
//! Плоские координаты поиска заданы в клетках от угла плитки старта, поэтому углы сетки — точные
//! целые числа на любом удалении от нуля мира. Поиск — `async`: между обращениями к плиткам он не
//! удерживает их, и продолжается с того же места после подгрузки.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::sync::Arc;

use glam::{DVec2, DVec3};

use super::bake::{entry_point, tile_length};
use super::map::Shared;
use super::{Edge, NavIndex, NavTile, Portal, SIDE, TILE_CELLS};
use crate::{MAX_PATH_POINTS, PathError, PathStatus};

/// Допуск касания в клетках.
const EPSILON: f64 = 1.0e-5;
/// Ближе этого в метрах точки пути сливаются.
const MERGE_DISTANCE: f64 = 1.0e-5;
/// Наибольшее число переходов между полигонами в одном маршруте.
const MAX_GATES: usize = 1 << 19;
/// Шагов между уступками другим поискам.
const STEPS_PER_TURN: usize = 256;
/// Проходов спрямления и подтяжки углов.
const SMOOTH_PASSES: usize = 8;
/// Делений отрезка после удвоений при поиске самого длинного среза угла.
const CUT_STEPS: usize = 5;
/// Переходов в срезе угла, начиная с которых он не растёт и не уточняется: оставшийся слабый излом
/// дешевле спрямить следующим проходом, чем проходить длинный срез заново.
const MAX_CHORD: usize = 256;
const MAX_REFINED_CHORD: usize = 32;
/// Полигонов, которые проверяются с дальнего конца прямой до прохода всей прямой.
const NEAR_END: usize = 32;
/// Расстояние от угла в клетках для дешёвой проверки, держит ли его препятствие.
const LOCAL_CUT: f64 = 16.0;
/// Координаты в клетках дальше этого не представимы в `f64` с точностью до клетки.
const MAX_CELLS: f64 = (1_u64 << 52) as f64;
/// Расстояние от угла в клетках, на котором проверяется, держит ли его препятствие.
const CORNER_PROBE: f64 = 0.25;

/// Путь в мировых координатах; точки идут от старта к концу.
#[derive(Clone, Debug, PartialEq)]
pub struct NavPath {
    pub status: PathStatus,
    pub points: Vec<DVec3>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SearchError {
    Path(PathError),
    /// Нужная плитка не прочитана: ответ неизвестен.
    Unavailable,
}

type Found<T> = Result<T, SearchError>;

/// Плитка и полигон в ней.
type Node = (u32, u32);

/// Точка поверхности в координатах поиска.
#[derive(Clone, Copy, Debug)]
struct Spot {
    node: Node,
    at: DVec2,
}

/// Концы прохода относительно направления движения.
#[derive(Clone, Copy, Debug)]
pub(super) struct Side {
    pub left: DVec2,
    pub right: DVec2,
}

impl Side {
    /// Проход портала в координатах плитки; `forward` — от `a` к `b`.
    pub fn of(portal: &Portal, forward: bool) -> Self {
        Self::on_line(
            portal.axis,
            forward,
            portal.line.into(),
            portal.start.into(),
            portal.end.into(),
        )
    }

    fn on_line(axis: u8, forward: bool, line: f64, start: f64, end: f64) -> Self {
        let (low, high) = if axis == 0 {
            (DVec2::new(line, start), DVec2::new(line, end))
        } else {
            (DVec2::new(start, line), DVec2::new(end, line))
        };
        if forward == (axis == 0) {
            Self {
                left: high,
                right: low,
            }
        } else {
            Self {
                left: low,
                right: high,
            }
        }
    }

    pub fn middle(&self) -> DVec2 {
        (self.left + self.right) * 0.5
    }
}

/// Переход в полигон `node` через отрезок `start..end` линии сетки.
#[derive(Clone, Copy, Debug)]
struct Gate {
    axis: u8,
    forward: bool,
    line: i32,
    start: i32,
    end: i32,
    node: Node,
}

impl Gate {
    fn side(&self) -> Side {
        Side::on_line(
            self.axis,
            self.forward,
            self.line.into(),
            self.start.into(),
            self.end.into(),
        )
    }

    /// Тот же отрезок в обратную сторону, ведущий в `node`.
    fn reversed(&self, node: Node) -> Self {
        Self {
            forward: !self.forward,
            node,
            ..*self
        }
    }
}

/// Последовательность переходов без повторных заходов в один полигон.
struct Chain {
    start: Node,
    gates: Vec<Gate>,
    seen: HashMap<Node, usize>,
}

impl Chain {
    fn new(start: Node) -> Self {
        Self {
            start,
            gates: Vec::new(),
            seen: HashMap::from([(start, 0)]),
        }
    }

    fn node(&self) -> Node {
        self.gates.last().map_or(self.start, |gate| gate.node)
    }

    fn push(&mut self, gate: Gate) -> Found<()> {
        if let Some(&len) = self.seen.get(&gate.node) {
            for gate in self.gates.drain(len..) {
                self.seen.remove(&gate.node);
            }
            self.seen.insert(gate.node, len);
            return Ok(());
        }
        if self.gates.len() == MAX_GATES {
            return Err(SearchError::Path(PathError::SearchLimit));
        }
        self.gates.push(gate);
        self.seen.insert(gate.node, self.gates.len());
        Ok(())
    }
}

/// Маршрут: углы и переходы между соседними углами. Переходы хранятся, чтобы сглаживание не
/// проходило прямые участки заново.
struct Route {
    corners: Vec<Spot>,
    legs: Vec<Vec<Gate>>,
}

impl Route {
    fn length(&self) -> f64 {
        self.corners
            .windows(2)
            .map(|pair| pair[0].at.distance(pair[1].at))
            .sum()
    }

    /// Добавляет участок, который начинается в последнем углу.
    fn push(&mut self, leg: Vec<Gate>, corner: Spot) {
        self.legs.push(leg);
        self.corners.push(corner);
    }
}

/// Пары точек, между которыми прямого прохода нет, и доля отрезка до препятствия.
type Blocked = HashMap<([u64; 2], [u64; 2], Node, Node), f64>;

pub(super) struct Search {
    shared: Arc<Shared>,
    anchor: [i64; 2],
    cell: f64,
    /// Оставшиеся раскрытия запроса, общие для всех уровней поиска.
    budget: usize,
    steps: usize,
}

impl Search {
    pub fn new(shared: Arc<Shared>, budget: usize) -> Self {
        Self {
            cell: f64::from(shared.config.cell_size),
            anchor: [0; 2],
            budget,
            steps: 0,
            shared,
        }
    }

    pub async fn find_path(mut self, from: DVec3, to: DVec3) -> Found<NavPath> {
        let supported = |point: DVec3| (point / self.cell).abs().cmplt(DVec3::splat(MAX_CELLS));
        if !supported(from).all() || !supported(to).all() {
            return Err(SearchError::Path(PathError::InvalidPoint));
        }
        let corner = |value: f64| (value / self.cell / TILE_CELLS as f64).floor() as i64;
        self.anchor = [corner(from.x), corner(from.z)];
        let start = self
            .locate(from)
            .await?
            .ok_or(SearchError::Path(PathError::StartOffMesh))?;
        let island = self.island(start.node).await?;
        let goal = match self.locate(to).await? {
            Some(goal) if self.island(goal.node).await? == island => Some(goal),
            _ => None,
        };
        let (end, status) = match goal {
            Some(goal) => (goal, PathStatus::Found),
            None => (self.nearest(island, to).await?, PathStatus::Partial),
        };
        let corners = self.route(start, end).await?;

        let mut points: Vec<DVec3> = Vec::with_capacity(corners.len());
        for (index, corner) in corners.iter().enumerate() {
            let mut point = self.world(*corner).await?;
            if index == 0 {
                (point.x, point.z) = (from.x, from.z);
            } else if index + 1 == corners.len() && status == PathStatus::Found {
                (point.x, point.z) = (to.x, to.z);
            }
            if points
                .last()
                .is_none_or(|last| last.distance(point) > MERGE_DISTANCE)
            {
                points.push(point);
            }
        }
        if points.len() > MAX_PATH_POINTS {
            return Err(SearchError::Path(PathError::TooManyPoints));
        }
        Ok(NavPath { status, points })
    }

    fn index(&self) -> &NavIndex {
        &self.shared.index
    }

    async fn tile(&self, tile: u32) -> Found<Arc<NavTile>> {
        std::future::poll_fn(|_| self.shared.poll_tile(tile))
            .await
            .map_err(|()| SearchError::Unavailable)
    }

    /// Уступает другим поискам после пачки шагов.
    async fn step(&mut self) {
        self.steps += 1;
        if self.steps.is_multiple_of(STEPS_PER_TURN) {
            let mut yielded = false;
            std::future::poll_fn(|context| {
                if std::mem::replace(&mut yielded, true) {
                    return std::task::Poll::Ready(());
                }
                context.waker().wake_by_ref();
                std::task::Poll::Pending
            })
            .await;
        }
    }

    async fn expand(&mut self) -> Found<()> {
        self.budget = self
            .budget
            .checked_sub(1)
            .ok_or(SearchError::Path(PathError::SearchLimit))?;
        self.shared.count_expansion();
        self.step().await;
        Ok(())
    }

    /// Угол плитки в координатах поиска.
    fn offset(&self, tile: u32) -> DVec2 {
        let info = &self.index().tiles[tile as usize];
        DVec2::new(
            ((info.x - self.anchor[0]) * TILE_CELLS) as f64,
            ((info.z - self.anchor[1]) * TILE_CELLS) as f64,
        )
    }

    fn to_cells(&self, point: DVec3) -> DVec2 {
        DVec2::new(
            point.x / self.cell - (self.anchor[0] * TILE_CELLS) as f64,
            point.z / self.cell - (self.anchor[1] * TILE_CELLS) as f64,
        )
    }

    async fn world(&self, spot: Spot) -> Found<DVec3> {
        let tile = self.tile(spot.node.0).await?;
        let local = spot.at - self.offset(spot.node.0);
        let base = self.index().tiles[spot.node.0 as usize].base_y;
        Ok(DVec3::new(
            (spot.at.x + (self.anchor[0] * TILE_CELLS) as f64) * self.cell,
            base + tile.polys[spot.node.1 as usize].height(local),
            (spot.at.y + (self.anchor[1] * TILE_CELLS) as f64) * self.cell,
        ))
    }

    async fn component(&self, node: Node) -> Found<u32> {
        let local = self.tile(node.0).await?.component_of(node.1);
        Ok(self.index().tiles[node.0 as usize].first_component + local)
    }

    async fn island(&self, node: Node) -> Found<u32> {
        let component = self.component(node).await?;
        Ok(self.index().components[component as usize].island)
    }

    /// Полигон над точкой с ближайшей по высоте поверхностью в пределах роста агента.
    async fn locate(&self, point: DVec3) -> Found<Option<Spot>> {
        let at = self.to_cells(point);
        let reach = f64::from(self.shared.config.agent_height);
        let side = TILE_CELLS as f64;
        let range = |value: f64, anchor: i64| {
            let tile = |value: f64| anchor + (value / side).floor() as i64;
            tile(value - EPSILON)..=tile(value + EPSILON)
        };
        let mut tiles = Vec::new();
        for z in range(at.y, self.anchor[1]) {
            for x in range(at.x, self.anchor[0]) {
                tiles.extend(self.index().column(x, z));
            }
        }
        let mut best: Option<(f64, Spot)> = None;
        for tile in tiles {
            let info = &self.index().tiles[tile as usize];
            let y = point.y - info.base_y;
            if y < f64::from(info.min_y) - reach || y > f64::from(info.max_y) + reach {
                continue;
            }
            let local = at - self.offset(tile);
            let data = self.tile(tile).await?;
            for (index, poly) in data.polys.iter().enumerate() {
                let inside = local.cmpge(poly.low() - EPSILON).all()
                    && local.cmple(poly.high() + EPSILON).all();
                if !inside {
                    continue;
                }
                let distance = (poly.height(local) - y).abs();
                if distance <= reach && best.is_none_or(|(nearest, _)| distance < nearest) {
                    let node = (tile, index as u32);
                    best = Some((distance, Spot { node, at }));
                }
            }
        }
        Ok(best.map(|(_, spot)| spot))
    }

    /// Точка острова, ближайшая к цели в плоскости; из равных — ближайшая по высоте.
    async fn nearest(&mut self, island: u32, to: DVec3) -> Found<Spot> {
        // Очередь охватывает все компоненты острова: у большой сетки её строит фоновый поток.
        std::future::poll_fn(|_| self.shared.poll_background()).await;
        let target = self.to_cells(to);
        let mut open: BinaryHeap<Reverse<(u64, u32)>> = self
            .index()
            .components
            .iter()
            .enumerate()
            .filter(|(_, component)| component.island == island)
            .map(|(number, component)| {
                let offset = self.offset(component.tile);
                let corner =
                    |cell: [u16; 2]| offset + DVec2::new(f64::from(cell[0]), f64::from(cell[1]));
                let nearest = target.clamp(corner(component.min), corner(component.max));
                Reverse((nearest.distance(target).to_bits(), number as u32))
            })
            .collect();
        let mut best: Option<((f64, f64), Spot)> = None;
        while let Some(Reverse((bound, number))) = open.pop() {
            if best.is_some_and(|((distance, _), _)| f64::from_bits(bound) > distance) {
                break;
            }
            self.expand().await?;
            let component = self.index().components[number as usize];
            let info = self.index().tiles[component.tile as usize];
            let offset = self.offset(component.tile);
            let tile = self.tile(component.tile).await?;
            let local = &tile.components[(number - info.first_component) as usize];
            for index in local.first_poly..local.first_poly + local.polys {
                let poly = &tile.polys[index as usize];
                let point = (target - offset).clamp(poly.low(), poly.high());
                let height = (info.base_y + poly.height(point) - to.y).abs();
                let at = point + offset;
                let score = (at.distance(target), height);
                if best.is_none_or(|(nearest, _)| score < nearest) {
                    let node = (component.tile, index);
                    best = Some((score, Spot { node, at }));
                }
            }
        }
        best.map(|(_, spot)| spot).ok_or(SearchError::Unavailable)
    }

    async fn route(&mut self, start: Spot, goal: Spot) -> Found<Vec<Spot>> {
        if start.node == goal.node || self.trace(start, goal).await?.is_some() {
            return Ok(vec![start, goal]);
        }
        let gates = if self.shared.direct {
            self.polygon_route(start, goal, true)
                .await?
                .ok_or(SearchError::Unavailable)?
        } else {
            self.entry_route(start, goal).await?
        };
        let mut route = pull(start, goal, &gates);
        drop(gates);
        let mut blocked = Blocked::new();
        for _ in 0..SMOOTH_PASSES {
            route = self.shorten(route, &mut blocked).await?;
            if !self.tighten(&mut route).await? {
                break;
            }
        }
        Ok(route.corners)
    }

    /// Срезает углы, которых не держит препятствие: воронка по полигонам самого длинного среза
    /// переносит угол к настоящему краю. Возвращает `true`, если путь изменился.
    async fn tighten(&mut self, route: &mut Route) -> Found<bool> {
        let mut result = Route {
            corners: vec![route.corners[0]],
            legs: Vec::with_capacity(route.legs.len()),
        };
        let mut changed = false;
        let mut legs = std::mem::take(&mut route.legs).into_iter();
        let mut approach = legs.next().unwrap_or_default();
        for (index, leave) in legs.enumerate() {
            let from = result.corners[result.corners.len() - 1];
            let (corner, to) = (route.corners[index + 1], route.corners[index + 2]);
            match self.cut(from, corner, to, &approach, &leave).await? {
                Some(mut pulled) => {
                    approach = pulled.legs.pop().unwrap_or_default();
                    pulled.corners.pop();
                    let inner = pulled.corners.into_iter().skip(1);
                    for (leg, corner) in pulled.legs.into_iter().zip(inner) {
                        result.push(leg, corner);
                    }
                    changed = true;
                }
                None => result.push(std::mem::replace(&mut approach, leave), corner),
            }
        }
        result.push(approach, route.corners[route.corners.len() - 1]);
        *route = result;
        Ok(changed)
    }

    /// Более короткий путь `from — to` в обход угла по полигонам его среза.
    async fn cut(
        &mut self,
        from: Spot,
        corner: Spot,
        to: Spot,
        approach: &[Gate],
        leave: &[Gate],
    ) -> Found<Option<Route>> {
        let back = reversed(from.node, approach);
        let sides = [corner.at.distance(from.at), corner.at.distance(to.at)];
        // Концы среза на расстоянии `reach` от угла, не дальше концов отрезков.
        let ends = |reach: f64| {
            let [a, b] = sides.map(|side| (reach / side).min(1.0));
            (along(corner, from, &back, a), along(corner, to, leave, b))
        };
        let longest = sides[0].max(sides[1]);
        let mut clear = CORNER_PROBE.min(sides[0].min(sides[1]) * 0.5);
        let ((a, _), (b, _)) = ends(clear);
        let Some(mut chord) = self.trace(a, b).await? else {
            return Ok(None);
        };
        // Удвоение до препятствия, затем деление: проверка не проходит участки дальше среза.
        let mut blocked = None;
        while clear < longest && blocked.is_none() && chord.len() < MAX_CHORD {
            let reach = (clear * 2.0).min(longest);
            let ((a, _), (b, _)) = ends(reach);
            match self.trace(a, b).await? {
                Some(gates) => (clear, chord) = (reach, gates),
                None => blocked = Some(reach),
            }
        }
        for _ in 0..CUT_STEPS {
            let Some(limit) = blocked.filter(|_| chord.len() < MAX_REFINED_CHORD) else {
                break;
            };
            let reach = (clear + limit) * 0.5;
            let ((a, _), (b, _)) = ends(reach);
            match self.trace(a, b).await? {
                Some(gates) => (clear, chord) = (reach, gates),
                None => blocked = Some(reach),
            }
        }
        let ((_, first), (_, second)) = ends(clear);
        let mut chain = Chain::new(from.node);
        let approach = &approach[..approach.len() - first];
        for gate in approach.iter().chain(&chord).chain(&leave[second..]) {
            chain.push(*gate)?;
        }
        let pulled = pull(from, to, &chain.gates);
        let old = from.at.distance(corner.at) + corner.at.distance(to.at);
        Ok((pulled.length() < old - EPSILON).then_some(pulled))
    }

    /// Держит ли препятствие угол между `from` и `to`: закрыты и короткий срез, и самый длинный равнобедренный.
    /// Второй открыт, когда путь обходит небольшое препятствие с неудачной стороны.
    async fn held(
        &mut self,
        [from, corner, to]: [Spot; 3],
        approach: &[Gate],
        leave: &[Gate],
    ) -> Found<bool> {
        let back = reversed(from.node, approach);
        let sides = [corner.at.distance(from.at), corner.at.distance(to.at)];
        let longest = sides[0].min(sides[1]);
        for reach in [longest.min(LOCAL_CUT), longest] {
            let (a, _) = along(corner, from, &back, reach / sides[0]);
            let (b, _) = along(corner, to, leave, reach / sides[1]);
            if self.trace(a, b).await?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Убирает углы, которые можно обойти по прямой. Сначала проверяется прямая до ближайшего угла,
    /// который держит препятствие: дешёвые местные срезы заменяют повторные проходы длинных
    /// отрезков. Если прямая закрыта, следующая цель — угол перед препятствием. `failed` хранит
    /// отказы прошлых проходов.
    async fn shorten(&mut self, mut route: Route, failed: &mut Blocked) -> Found<Route> {
        let last = route.corners.len() - 1;
        let mut result = Route {
            corners: vec![route.corners[0]],
            legs: Vec::with_capacity(last),
        };
        let mut from = 0;
        let mut held = 0;
        while from < last {
            held = held.max(from + 1);
            while held < last {
                let spots = [held - 1, held, held + 1].map(|index| route.corners[index]);
                let (approach, leave) = (&route.legs[held - 1], &route.legs[held]);
                if self.held(spots, approach, leave).await? {
                    break;
                }
                held += 1;
            }
            let mut clear = from + 1;
            let mut leg = None;
            let mut next = held;
            while next > clear {
                let (a, b) = (route.corners[from], route.corners[next]);
                let bits = |spot: Spot| spot.at.to_array().map(f64::to_bits);
                let key = (bits(a), bits(b), a.node, b.node);
                let traced = match failed.get(&key) {
                    Some(&reach) => Err(reach),
                    // Чаще всего прямую закрывает край у самого `b`: это видно и с его стороны.
                    None => match self.trace_reach(b, a, NEAR_END).await? {
                        Err(reach) if reach < 1.0 => Err(1.0 - reach),
                        _ => self.trace_reach(a, b, usize::MAX).await?,
                    },
                };
                match traced {
                    Ok(gates) => (clear, leg) = (next, Some(gates)),
                    Err(reach) => {
                        failed.insert(key, reach);
                        // Последний угол не дальше места, где прямая упёрлась.
                        let limit = a.at.distance(b.at) * reach;
                        next = (clear..next)
                            .rev()
                            .find(|&index| a.at.distance(route.corners[index].at) <= limit)
                            .unwrap_or(clear);
                    }
                }
            }
            let leg = leg.unwrap_or_else(|| std::mem::take(&mut route.legs[from]));
            result.push(leg, route.corners[clear]);
            from = clear;
        }
        Ok(result)
    }

    /// Переходы отрезка, если он проходит по связанным полигонам и заканчивается в полигоне `to`.
    async fn trace(&mut self, from: Spot, to: Spot) -> Found<Option<Vec<Gate>>> {
        Ok(self.trace_reach(from, to, usize::MAX).await?.ok())
    }

    /// Как [`Self::trace`]; для закрытого отрезка — пройденная доля. После `limit` полигонов проход
    /// останавливается и считается открытым: доля 1.
    async fn trace_reach(
        &mut self,
        from: Spot,
        to: Spot,
        limit: usize,
    ) -> Found<Result<Vec<Gate>, f64>> {
        let ray = Ray {
            origin: from.at,
            delta: to.at - from.at,
        };
        let mut seen = HashMap::from([(from.node, None::<(Node, Gate)>)]);
        let mut open = vec![(0.0, from.node)];
        let mut gates = Vec::new();
        let mut reach = 0.0_f64;
        let mut visited = 0;
        while let Some((entered, node)) = open.pop() {
            if visited == limit {
                return Ok(Err(1.0));
            }
            visited += 1;
            self.expand().await?;
            reach = reach.max(entered);
            let offset = self.offset(node.0);
            let poly = self.tile(node.0).await?.polys[node.1 as usize];
            let Some((_, leave)) = ray.inside(poly.low() + offset, poly.high() + offset) else {
                continue;
            };
            let leave = leave.min(1.0);
            if node == to.node && leave >= 1.0 {
                let mut route = Vec::new();
                let mut current = node;
                while let Some((previous, gate)) = seen[&current] {
                    route.push(gate);
                    current = previous;
                }
                route.reverse();
                return Ok(Ok(route));
            }
            gates.clear();
            self.neighbors(node, true, Some((ray, entered, leave)), &mut gates)
                .await?;
            let mut next = Vec::new();
            for gate in &gates {
                if !seen.contains_key(&gate.node)
                    && let Some(at) = ray.crosses(gate, entered, leave)
                {
                    seen.insert(gate.node, Some((node, *gate)));
                    next.push((at, gate.node));
                }
            }
            next.sort_by(|left, right| left.0.total_cmp(&right.0));
            open.extend(next);
        }
        Ok(Err(reach))
    }

    /// Переходы из полигона; с `ray` — только те, которых касается его участок. `seams` включает
    /// переходы в соседние плитки.
    async fn neighbors(
        &self,
        node: Node,
        seams: bool,
        ray: Option<(Ray, f64, f64)>,
        output: &mut Vec<Gate>,
    ) -> Found<()> {
        let (tile, poly) = node;
        let offset = self.offset(tile);
        let keep = |gate: &Gate| {
            ray.is_none_or(|(ray, entered, leave)| ray.crosses(gate, entered, leave).is_some())
        };
        let mut peers = Vec::new();
        {
            let data = self.tile(tile).await?;
            for &link in data.links(poly) {
                let portal = &data.portals[link as usize];
                let gate = portal_gate(portal, poly, tile, offset);
                if keep(&gate) {
                    output.push(gate);
                }
            }
            let rect = &data.polys[poly as usize];
            let on_border = (0..2).any(|axis| rect.min[axis] == 0 || rect.max[axis] == SIDE);
            if seams && on_border {
                let first_entry = self.index().tiles[tile as usize].first_entry;
                for edge in data.edges.iter().filter(|edge| edge.poly == poly) {
                    let entry = first_entry + edge.entry;
                    for (peer, start, end) in self.peers(entry) {
                        let (start, end) = (start.max(edge.start), end.min(edge.end));
                        if start < end {
                            let gate = self.seam_gate(entry, start, end, node);
                            if keep(&gate) {
                                peers.push((entry, peer, start, end));
                            }
                        }
                    }
                }
            }
        }
        for (entry, peer, start, end) in peers {
            let peer_tile = self.index().tile_of_entry(peer);
            let data = self.tile(peer_tile).await?;
            let local = peer - self.index().tiles[peer_tile as usize].first_entry;
            for edge in data.entry_edges(local) {
                let (start, end) = (start.max(edge.start), end.min(edge.end));
                if start < end {
                    let gate = self.seam_gate(entry, start, end, (peer_tile, edge.poly));
                    if keep(&gate) {
                        output.push(gate);
                    }
                }
            }
        }
        Ok(())
    }

    /// Входы соседних плиток, связанные с `entry`, и клетки прохода.
    fn peers(&self, entry: u32) -> impl Iterator<Item = (u32, u16, u16)> {
        self.index().links_of(entry).map(move |link| {
            let peer = if link.a == entry { link.b } else { link.a };
            (peer, link.start, link.end)
        })
    }

    /// Переход через клетки `start..end` входа наружу плитки.
    fn seam_gate(&self, entry: u32, start: u16, end: u16, node: Node) -> Gate {
        let side = self.index().entries[entry as usize].side;
        let axis = side / 2;
        let forward = side % 2 == 1;
        let offset = self.offset(self.index().tile_of_entry(entry));
        let (across, along) = if axis == 0 {
            (offset.x, offset.y)
        } else {
            (offset.y, offset.x)
        };
        Gate {
            axis,
            forward,
            line: across as i32 + if forward { i32::from(SIDE) } else { 0 },
            start: along as i32 + i32::from(start),
            end: along as i32 + i32::from(end),
            node,
        }
    }

    /// Середина полигона; высота тоже в клетках, поэтому расстояния трёхмерны.
    async fn center(&self, node: Node) -> Found<DVec3> {
        let tile = self.tile(node.0).await?;
        let poly = &tile.polys[node.1 as usize];
        let middle = (poly.low() + poly.high()) * 0.5;
        Ok(self.lift(node, &tile, middle + self.offset(node.0)))
    }

    fn lift(&self, node: Node, tile: &NavTile, at: DVec2) -> DVec3 {
        let local = at - self.offset(node.0);
        let base = self.index().tiles[node.0 as usize].base_y;
        let y = (base + tile.polys[node.1 as usize].height(local)) / self.cell;
        DVec3::new(at.x, y, at.y)
    }

    async fn point(&self, spot: Spot) -> Found<DVec3> {
        Ok(self.lift(spot.node, &*self.tile(spot.node.0).await?, spot.at))
    }

    /// Поиск по полигонам. Без `seams` остаётся внутри плитки старта; `None` — цель там
    /// недостижима.
    async fn polygon_route(
        &mut self,
        start: Spot,
        goal: Spot,
        seams: bool,
    ) -> Found<Option<Vec<Gate>>> {
        let target = self.point(goal).await?;
        let first = self.point(start).await?;
        let mut best = HashMap::from([(start.node, (0.0_f64, first, None::<(Node, Gate)>))]);
        let mut closed = HashSet::new();
        let mut open = BinaryHeap::from([Reverse((first.distance(target).to_bits(), start.node))]);
        let mut gates = Vec::new();
        while let Some(Reverse((_, node))) = open.pop() {
            if node == goal.node {
                let mut route = Vec::new();
                let mut current = node;
                while let Some((previous, gate)) = best[&current].2 {
                    route.push(gate);
                    current = previous;
                }
                route.reverse();
                return Ok(Some(route));
            }
            if !closed.insert(node) {
                continue;
            }
            self.expand().await?;
            let (cost, position, _) = best[&node];
            gates.clear();
            self.neighbors(node, seams, None, &mut gates).await?;
            for gate in &gates {
                if closed.contains(&gate.node) {
                    continue;
                }
                let tile = self.tile(gate.node.0).await?;
                let middle = self.lift(gate.node, &tile, gate.side().middle());
                let center = if gate.node == goal.node {
                    target
                } else {
                    self.center(gate.node).await?
                };
                let candidate = cost + position.distance(middle) + middle.distance(center);
                if best
                    .get(&gate.node)
                    .is_none_or(|(known, ..)| candidate < *known)
                {
                    best.insert(gate.node, (candidate, center, Some((node, *gate))));
                    let estimate = candidate + center.distance(target);
                    open.push(Reverse((estimate.to_bits(), gate.node)));
                }
            }
        }
        Ok(None)
    }

    fn entry_position(&self, entry: u32) -> DVec3 {
        let info = &self.index().entries[entry as usize];
        let tile = self.index().tile_of_entry(entry);
        let at = self.offset(tile) + entry_point(info);
        let y = self.index().tiles[tile as usize].base_y + f64::from(info.y);
        DVec3::new(at.x, y / self.cell, at.y)
    }

    /// Длины путей от точки до всех входов её компоненты.
    async fn entry_costs(&self, spot: Spot) -> Found<Vec<(u32, f64)>> {
        let component = self.component(spot.node).await?;
        let tile = self.tile(spot.node.0).await?;
        let info = &self.index().components[component as usize];
        let first_entry = self.index().tiles[spot.node.0 as usize].first_entry;
        let from = spot.at - self.offset(spot.node.0);
        let y = f64::from(tile.polys[spot.node.1 as usize].height(from) as f32);
        Ok((info.first_entry..info.first_entry + info.entries)
            .map(|entry| {
                let target = &self.index().entries[entry as usize];
                let length = tile_length(
                    &tile,
                    spot.node.1,
                    entry - first_entry,
                    [from, entry_point(target)],
                    [y, f64::from(target.y)],
                    1.0 / self.cell,
                );
                (entry, length)
            })
            .collect())
    }

    /// Поиск по входам плиток, затем переходы внутри выбранных плиток по одной.
    async fn entry_route(&mut self, start: Spot, goal: Spot) -> Found<Vec<Gate>> {
        let target = self.point(goal).await?;
        let goal_component = self.component(goal.node).await?;
        let goal_costs: HashMap<u32, f64> = self.entry_costs(goal).await?.into_iter().collect();
        // Прямой путь внутри общей компоненты сравнивается с обходом через соседние плитки.
        let mut inner = None;
        let mut finish: (f64, Option<u32>) = (f64::INFINITY, None);
        if self.component(start.node).await? == goal_component {
            inner = self.polygon_route(start, goal, false).await?;
            if let Some(gates) = &inner {
                let from = self.point(start).await?;
                let sides: Vec<Side> = gates.iter().map(Gate::side).collect();
                finish.0 = polyline_length(start.at, goal.at, &sides).hypot(target.y - from.y);
            }
        }
        let mut best = HashMap::<u32, (f64, Option<u32>)>::new();
        let mut open = BinaryHeap::new();
        for (entry, cost) in self.entry_costs(start).await? {
            best.insert(entry, (cost, None));
            let estimate = cost + self.entry_position(entry).distance(target);
            open.push(Reverse((estimate.to_bits(), entry, cost.to_bits())));
        }
        while let Some(Reverse((estimate, entry, cost))) = open.pop() {
            if f64::from_bits(estimate) >= finish.0 {
                break;
            }
            let cost = f64::from_bits(cost);
            if cost > best[&entry].0 {
                continue;
            }
            self.expand().await?;
            let position = self.entry_position(entry);
            let component = self.index().entries[entry as usize].component;
            if component == goal_component && cost + goal_costs[&entry] < finish.0 {
                finish = (cost + goal_costs[&entry], Some(entry));
            }
            let info = self.index().components[component as usize];
            let inside = (info.first_entry..info.first_entry + info.entries)
                .filter(|&other| other != entry)
                .map(|other| (other, self.index().cost(entry, other)));
            let across = self
                .peers(entry)
                .map(|(peer, ..)| (peer, position.distance(self.entry_position(peer))));
            let next: Vec<(u32, f64)> = inside.chain(across).collect();
            for (other, length) in next {
                let candidate = cost + length;
                if best.get(&other).is_none_or(|(known, _)| candidate < *known) {
                    best.insert(other, (candidate, Some(entry)));
                    let estimate = candidate + self.entry_position(other).distance(target);
                    open.push(Reverse((estimate.to_bits(), other, candidate.to_bits())));
                }
            }
        }
        let (cost, last) = finish;
        if cost.is_infinite() {
            // Остров общий, но путь по проходам не нашёлся: файл противоречив.
            return Err(SearchError::Unavailable);
        }
        let Some(last) = last else {
            return Ok(inner.unwrap_or_default());
        };
        let mut entries = vec![last];
        while let Some(previous) = best[&entries[entries.len() - 1]].1 {
            entries.push(previous);
        }
        entries.reverse();
        drop(best);
        drop(open);

        let mut chain = Chain::new(start.node);
        self.walk_to_entry(&mut chain, entries[0]).await?;
        for pair in entries.windows(2) {
            self.step().await;
            let component = |entry: u32| self.index().entries[entry as usize].component;
            if component(pair[0]) == component(pair[1]) {
                self.walk_to_entry(&mut chain, pair[1]).await?;
            } else {
                self.cross(&mut chain, pair[0], pair[1]).await?;
            }
        }
        // Из компоненты цели до неё ведёт обращённый путь от цели к последнему входу.
        let mut back = Chain::new(goal.node);
        self.walk_to_entry(&mut back, last).await?;
        self.walk_along(&mut chain, last, back.node().1).await?;
        while let Some(gate) = back.gates.pop() {
            chain.push(gate.reversed(back.node()))?;
        }
        Ok(chain.gates)
    }

    /// Доводит цепочку внутри плитки до любого полигона входа.
    async fn walk_to_entry(&self, chain: &mut Chain, entry: u32) -> Found<()> {
        let (tile, mut poly) = chain.node();
        let offset = self.offset(tile);
        let local = entry - self.index().tiles[tile as usize].first_entry;
        let data = self.tile(tile).await?;
        for _ in 0..=data.polys.len() {
            let Some(portal) = data.hop(poly, local) else {
                return Ok(());
            };
            let gate = portal_gate(portal, poly, tile, offset);
            poly = gate.node.1;
            chain.push(gate)?;
        }
        Err(SearchError::Unavailable)
    }

    /// Проходит вдоль грани плитки до полигона `target` того же входа.
    async fn walk_along(&self, chain: &mut Chain, entry: u32, target: u32) -> Found<()> {
        let (tile, poly) = chain.node();
        let data = self.tile(tile).await?;
        let local = entry - self.index().tiles[tile as usize].first_entry;
        let edges = data.entry_edges(local);
        let find = |poly: u32| {
            edges
                .iter()
                .position(|edge| edge.poly == poly)
                .ok_or(SearchError::Unavailable)
        };
        let (mut from, to) = (find(poly)?, find(target)?);
        let side = self.index().entries[entry as usize].side;
        let border = if side.is_multiple_of(2) { 0 } else { SIDE - 1 };
        while from != to {
            let next = if from < to { from + 1 } else { from - 1 };
            let (current, following) = (edges[from], edges[next]);
            let portal = data
                .links(current.poly)
                .iter()
                .map(|&link| &data.portals[link as usize])
                .find(|portal| {
                    (portal.a == following.poly || portal.b == following.poly)
                        && portal.axis != side / 2
                        && (portal.start..portal.end).contains(&border)
                })
                .ok_or(SearchError::Unavailable)?;
            chain.push(portal_gate(portal, current.poly, tile, self.offset(tile)))?;
            from = next;
        }
        Ok(())
    }

    /// Переходит через шов из входа `from` во вход `to` соседней плитки в ближайшем проходе.
    async fn cross(&self, chain: &mut Chain, from: u32, to: u32) -> Found<()> {
        let (tile, poly) = chain.node();
        let local = from - self.index().tiles[tile as usize].first_entry;
        let overlap = |edge: &Edge, start: u16, end: u16| {
            let (start, end) = (edge.start.max(start), edge.end.min(end));
            (start < end).then_some((start, end))
        };
        let (target, start, end) = {
            let data = self.tile(tile).await?;
            let edges = data.entry_edges(local);
            let current = edges
                .iter()
                .find(|edge| edge.poly == poly)
                .ok_or(SearchError::Unavailable)?;
            self.peers(from)
                .filter(|(peer, ..)| *peer == to)
                .flat_map(|(_, start, end)| {
                    edges
                        .iter()
                        .filter_map(move |edge| Some((edge, overlap(edge, start, end)?)))
                })
                .min_by_key(|(edge, (start, end))| {
                    let gap = edge.start.saturating_sub(current.end)
                        + current.start.saturating_sub(edge.end);
                    (edge.poly != poly, gap, Reverse(end - start))
                })
                .map(|(edge, (start, end))| (edge.poly, start, end))
                .ok_or(SearchError::Unavailable)?
        };
        self.walk_along(chain, from, target).await?;
        let peer_tile = self.index().tile_of_entry(to);
        let local = to - self.index().tiles[peer_tile as usize].first_entry;
        let data = self.tile(peer_tile).await?;
        let (edge, (start, end)) = data
            .entry_edges(local)
            .iter()
            .filter_map(|edge| Some((edge, overlap(edge, start, end)?)))
            .max_by_key(|(_, (start, end))| end - start)
            .ok_or(SearchError::Unavailable)?;
        chain.push(self.seam_gate(from, start, end, (peer_tile, edge.poly)))
    }
}

/// Точка отрезка `from — to` на доле `ratio` с её полигоном и числом пройденных переходов.
fn along(from: Spot, to: Spot, gates: &[Gate], ratio: f64) -> (Spot, usize) {
    let ray = Ray {
        origin: from.at,
        delta: to.at - from.at,
    };
    let passed = gates
        .iter()
        .take_while(|gate| {
            ray.crosses(gate, 0.0, 1.0)
                .is_some_and(|crossed| crossed <= ratio)
        })
        .count();
    let spot = Spot {
        node: gates[..passed].last().map_or(from.node, |gate| gate.node),
        at: from.at + ray.delta * ratio,
    };
    (spot, passed)
}

/// Переходы `gates` из `start` в обратном порядке: от последнего полигона к `start`.
fn reversed(start: Node, gates: &[Gate]) -> Vec<Gate> {
    (0..gates.len())
        .rev()
        .map(|index| {
            let previous = index
                .checked_sub(1)
                .map_or(start, |index| gates[index].node);
            gates[index].reversed(previous)
        })
        .collect()
}

/// Кратчайший путь через проходы. Углы лежат на разных проходах, поэтому участки между ними —
/// части `gates`.
fn pull(start: Spot, end: Spot, gates: &[Gate]) -> Route {
    let mut route = Route {
        corners: vec![start],
        legs: Vec::new(),
    };
    let mut passed = 0;
    for (at, gate) in funnel(start.at, end.at, gates.len(), |gate| gates[gate].side()) {
        let corner = Spot {
            node: gates[gate].node,
            at,
        };
        route.push(gates[passed..=gate].to_vec(), corner);
        passed = gate + 1;
    }
    route.push(gates[passed..].to_vec(), end);
    route
}

fn portal_gate(portal: &Portal, from: u32, tile: u32, offset: DVec2) -> Gate {
    let forward = portal.a == from;
    let (across, along) = if portal.axis == 0 {
        (offset.x, offset.y)
    } else {
        (offset.y, offset.x)
    };
    Gate {
        axis: portal.axis,
        forward,
        line: across as i32 + i32::from(portal.line),
        start: along as i32 + i32::from(portal.start),
        end: along as i32 + i32::from(portal.end),
        node: (tile, if forward { portal.b } else { portal.a }),
    }
}

/// Отрезок `origin + delta * t` при `t` от 0 до 1.
#[derive(Clone, Copy)]
struct Ray {
    origin: DVec2,
    delta: DVec2,
}

impl Ray {
    /// Значения `t`, при которых точка лежит в прямоугольнике с допуском.
    fn inside(&self, low: DVec2, high: DVec2) -> Option<(f64, f64)> {
        let mut range = (f64::NEG_INFINITY, f64::INFINITY);
        for axis in 0..2 {
            let (origin, delta) = (self.origin[axis], self.delta[axis]);
            let (low, high) = (low[axis] - EPSILON, high[axis] + EPSILON);
            if delta == 0.0 {
                if origin < low || origin > high {
                    return None;
                }
                continue;
            }
            let (a, b) = ((low - origin) / delta, (high - origin) / delta);
            range = (range.0.max(a.min(b)), range.1.min(a.max(b)));
        }
        (range.0 <= range.1).then_some(range)
    }

    /// Первое касание прохода на участке `entered..=leave`.
    fn crosses(&self, gate: &Gate, entered: f64, leave: f64) -> Option<f64> {
        let side = gate.side();
        let (low, high) = (side.left.min(side.right), side.left.max(side.right));
        let (first, last) = self.inside(low, high)?;
        let first = first.max(entered);
        (first <= last.min(leave)).then_some(first)
    }
}

fn cross(a: DVec2, b: DVec2) -> f64 {
    a.x * b.y - a.y * b.x
}

/// Углы кратчайшего пути через `count` проходов и номера проходов, на которых они лежат.
fn funnel(
    start: DVec2,
    end: DVec2,
    count: usize,
    side: impl Fn(usize) -> Side,
) -> Vec<(DVec2, usize)> {
    let mut corners = Vec::new();
    let (mut apex, mut left, mut right) = (start, start, start);
    let (mut left_gate, mut right_gate) = (0, 0);
    let mut index = 0;
    while index <= count {
        let next = if index == count {
            Side {
                left: end,
                right: end,
            }
        } else {
            side(index)
        };
        if cross(right - apex, next.right - apex) >= 0.0 {
            if apex == right || cross(left - apex, next.right - apex) <= 0.0 {
                right = next.right;
                right_gate = index;
            } else {
                corners.push((left, left_gate));
                (apex, right, right_gate) = (left, left, left_gate);
                index = left_gate + 1;
                continue;
            }
        }
        if cross(left - apex, next.left - apex) <= 0.0 {
            if apex == left || cross(right - apex, next.left - apex) >= 0.0 {
                left = next.left;
                left_gate = index;
            } else {
                corners.push((right, right_gate));
                (apex, left, left_gate) = (right, right, right_gate);
                index = right_gate + 1;
                continue;
            }
        }
        index += 1;
    }
    corners
}

/// Длина кратчайшего пути через проходы в плоскости.
pub(super) fn polyline_length(start: DVec2, end: DVec2, sides: &[Side]) -> f64 {
    let mut previous = start;
    let mut length = 0.0;
    for (point, _) in funnel(start, end, sides.len(), |index| sides[index]) {
        length += previous.distance(point);
        previous = point;
    }
    length + previous.distance(end)
}
