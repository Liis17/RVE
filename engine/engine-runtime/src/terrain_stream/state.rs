//! Загруженные чанки одного тирейна: чтение, декодирование, швы, формы столкновений и подготовка
//! к публикации. Состояние не знает о потоках: его ведут и подготовка сцены, и поток подгрузки.

use super::plan::{Plan, PlanInput, StreamArea};
use engine_physics::{BodyHandle, TerrainChunkShape, WorldBounds, query::TerrainMotion};
use engine_render::{PreparedTerrainChunk, TerrainChunkFormat};
use engine_resources::{ResourceError, ResourceHandle};
use engine_scene_render::terrain_chunk_data_from;
use engine_terrain::{ChunkCoord, TerrainChunk, TerrainDesc};
use glam::Vec3;
use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

/// Чтений одного тирейна в полёте, вместе с прочитанными, но не декодированными файлами.
const MAX_READS: usize = 8;

/// Чтение файла чанка; отмена — это drop.
pub(crate) type ChunkRead = Pin<Box<dyn Future<Output = Result<Vec<u8>, ResourceError>> + Send>>;

/// Источник файлов чанков. Ошибка `QueueFull` означает «повторить позже».
pub(crate) trait ChunkReader: Send + Sync {
    fn read(&self, path: &str) -> Result<ChunkRead, ResourceError>;
}

impl ChunkReader for ResourceHandle {
    fn read(&self, path: &str) -> Result<ChunkRead, ResourceError> {
        Ok(Box::pin(self.read_all(path)?.receive()))
    }
}

/// Неизменяемое описание подгружаемого тирейна сцены.
#[derive(Debug)]
pub(crate) struct TerrainSource {
    /// Virtual path манифеста, как в таблицах сцены.
    pub path: String,
    pub desc: TerrainDesc,
    pub(super) area: StreamArea,
    /// Наибольшее число одновременно полных чанков.
    pub capacity: usize,
    /// Хэши содержимого чанков, для которых построены дальние данные.
    pub hashes: BTreeMap<ChunkCoord, [u8; 32]>,
    /// Файлы чанков.
    pub files: BTreeMap<ChunkCoord, String>,
    /// Есть ли объект со столкновениями.
    pub collides: bool,
}

/// Ошибка одного чанка. Полный чанк не публикуется, остаётся дальний вид.
#[derive(Debug)]
pub(crate) struct ChunkError {
    pub coord: ChunkCoord,
    pub message: String,
    /// Файл прочитан, но не соответствует дальним данным: в них другой рельеф.
    pub stale: bool,
}

/// Полный чанк на стороне renderer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FullChunk {
    /// Подготовлен и отправлен render thread.
    Queued,
    Published,
    /// Снимается; новая публикация возможна после ответа.
    Removing,
}

struct PendingRead {
    read: ChunkRead,
    started: Instant,
}

pub(super) type Controllers = std::collections::HashMap<BodyHandle, Option<(WorldBounds, u32)>>;

pub(crate) struct TerrainState {
    pub source: Arc<TerrainSource>,
    pub(super) regional: Option<Box<super::regional::Regional>>,
    pub(super) far_distance: f64,
    pub(super) initial: bool,
    pub(super) body_limit: usize,
    requested: BTreeMap<BodyHandle, (WorldBounds, u32)>,
    pub(super) controlled: BTreeMap<ChunkCoord, Vec<BodyHandle>>,
    held: BTreeSet<ChunkCoord>,
    pub(super) startup: BTreeSet<ChunkCoord>,
    pub(super) forecast: BTreeSet<ChunkCoord>,
    pub(super) urgent: BTreeSet<ChunkCoord>,
    pub(super) probes: BTreeSet<ChunkCoord>,
    seams: BTreeMap<ChunkCoord, engine_terrain::TerrainSeams>,
    pub(super) plan: Plan,
    /// Чанки, чьи данные нужны для полных чанков плана: сами чанки и их соседи.
    region: BTreeSet<ChunkCoord>,
    /// Порядок чтения чанков плана.
    order: Vec<ChunkCoord>,
    reads: BTreeMap<ChunkCoord, PendingRead>,
    arrived: BTreeMap<ChunkCoord, Vec<u8>>,
    pub(super) chunks: Arc<BTreeMap<ChunkCoord, Arc<TerrainChunk>>>,
    stale: Arc<BTreeSet<ChunkCoord>>,
    pub(super) failed: BTreeSet<ChunkCoord>,
    full: BTreeMap<ChunkCoord, FullChunk>,
    /// Чанки, чьи тела уже отправлены физике.
    bodies: BTreeSet<ChunkCoord>,
    partial: BTreeSet<ChunkCoord>,
    warned: bool,
}

impl TerrainState {
    pub(super) fn new(source: Arc<TerrainSource>) -> Self {
        Self {
            source,
            regional: None,
            far_distance: f64::INFINITY,
            initial: false,
            body_limit: engine_physics::MAX_TERRAIN_BODIES,
            requested: Default::default(),
            controlled: Default::default(),
            held: Default::default(),
            startup: Default::default(),
            forecast: Default::default(),
            urgent: Default::default(),
            probes: Default::default(),
            seams: Default::default(),
            plan: Plan::default(),
            region: BTreeSet::new(),
            order: Vec::new(),
            reads: BTreeMap::new(),
            arrived: BTreeMap::new(),
            chunks: Arc::default(),
            stale: Arc::default(),
            failed: BTreeSet::new(),
            full: BTreeMap::new(),
            bodies: BTreeSet::new(),
            partial: Default::default(),
            warned: false,
        }
    }

    pub(super) fn snapshot(
        &self,
        far: Option<&Arc<engine_terrain::TerrainFar>>,
    ) -> engine_script::TerrainSnapshot {
        if let Some(r) = &self.regional {
            return engine_script::TerrainSnapshot::Regional {
                coverage: r.hierarchy.coverage().clone(),
                chunks: self.chunks.clone(),
                stale: self.stale.clone(),
                leaves: r.leaves.clone(),
            };
        }
        engine_script::TerrainSnapshot::Streaming {
            far: far.unwrap().clone(),
            chunks: self.chunks.clone(),
            stale: self.stale.clone(),
        }
    }

    pub(super) fn cancel_controller(&mut self, body: BodyHandle) {
        self.requested.remove(&body);
    }

    /// The initial loader supplies bounds local to each placement. Worker
    /// snapshots use the same tests with exact world origins and layer masks.
    pub(super) fn set_demand(
        &mut self,
        far: Option<&engine_terrain::TerrainFar>,
        instances: &[([f64; 3], u32)],
        moving: Option<&[TerrainMotion]>,
        controllers: &Controllers,
        installed: &BTreeSet<ChunkCoord>,
    ) {
        self.probes.clear();
        self.urgent.clear();
        self.held.clear();
        self.forecast.clear();
        self.controlled.clear();
        if moving.is_some() {
            self.startup.clear();
        }
        self.urgent.extend(&self.startup);
        self.requested
            .retain(|body, _| controllers.contains_key(body));
        for (&body, request) in controllers {
            if let Some(request) = request {
                self.requested.insert(body, *request);
            }
        }
        let mut visit = |b: WorldBounds, mask: u32, coords: &mut BTreeSet<ChunkCoord>| {
            for &(o, l) in instances {
                if mask & (1 << l) == 0 {
                    continue;
                }
                self.source.area.visit(
                    [
                        (b.min.x.next_down().next_down() - o[0]).next_down(),
                        (b.min.z.next_down().next_down() - o[2]).next_down(),
                    ],
                    [
                        (b.max.x.next_up().next_up() - o[0]).next_up(),
                        (b.max.z.next_up().next_up() - o[2]).next_up(),
                    ],
                    |c| {
                        self.probes.insert(c);
                        let range = self
                            .regional
                            .as_ref()
                            .and_then(|r| r.ranges.get(&c).copied())
                            .or_else(|| {
                                far.and_then(|f| {
                                    Some(
                                        f.chunk(c)?
                                            .height_range_q()
                                            .map(|h| f64::from(h) * f.height_step()),
                                    )
                                })
                            });
                        if let Some([lo, hi]) = range
                            && (b.min.y > (o[1] + hi).next_up().next_up()
                                || b.max.y < (o[1] + lo).next_down().next_down())
                        {
                            return;
                        }
                        coords.insert(c);
                    },
                );
            }
        };
        for m in moving.unwrap_or_default() {
            if m.held {
                visit(m.bounds, m.mask, &mut self.held);
            } else if m.dynamic {
                visit(m.bounds.swept(m.velocity / 60.), m.mask, &mut self.urgent);
            }
            visit(
                m.bounds.swept(m.velocity).expanded(32.),
                m.mask,
                &mut self.forecast,
            );
        }
        self.urgent.extend(&self.held);
        self.requested.retain(|&body, &mut (reach, mask)| {
            let mut coords = BTreeSet::new();
            visit(reach, mask, &mut coords);
            coords.retain(|c| !installed.contains(c) && !self.failed.contains(c));
            for &c in &coords {
                if !self.urgent.contains(&c) {
                    self.controlled.entry(c).or_default().push(body);
                }
                self.held.insert(c);
            }
            !coords.is_empty()
        });
        self.urgent.extend(&self.held);
    }

    /// Пересчитывает нужные чанки. Чтения и данные остальных чанков сбрасываются.
    pub(super) fn update(
        &mut self,
        cameras: &[[f64; 2]],
        origins: &[[f64; 3]],
        moving: Option<&[(WorldBounds, Vec3)]>,
    ) {
        let source = Arc::clone(&self.source);
        let mut plan = source.area.plan(&PlanInput {
            cameras,
            origins,
            moving,
            capacity: source.capacity,
            loaded_full: &|coord| {
                self.regional.as_ref().is_some_and(|r| {
                    r.installed.get(&engine_render::TerrainPageKey {
                        coord: [coord.x, coord.z],
                        level: 0,
                    }) == Some(&true)
                }) || matches!(
                    self.full.get(&coord),
                    Some(FullChunk::Queued | FullChunk::Published)
                )
            },
            loaded_bodies: &self.bodies,
        });
        if let Some(r) = &mut self.regional {
            if self.initial {
                let nearest: BTreeSet<_> = cameras
                    .iter()
                    .filter_map(|&camera| {
                        plan.full
                            .iter()
                            .min_by(|&&a, &&b| {
                                source
                                    .area
                                    .nearest(a, &[camera])
                                    .total_cmp(&source.area.nearest(b, &[camera]))
                            })
                            .copied()
                    })
                    .collect();
                plan.full.retain(|c| nearest.contains(c));
                plan.bodies.truncate(plan.under_count);
            }
            r.plan(
                &source.area,
                cameras,
                self.far_distance,
                &plan.full,
                self.initial,
            );
        }
        if !self.forecast.is_empty() {
            plan.bodies.retain(|c| !self.forecast.contains(c));
            plan.bodies.splice(0..0, self.forecast.iter().copied());
            plan.under_count = self.forecast.len();
        }
        if !self.urgent.is_empty() {
            plan.bodies.retain(|c| !self.urgent.contains(c));
            plan.bodies.splice(0..0, self.urgent.iter().copied());
            plan.under_count = self.urgent.len() + self.forecast.difference(&self.urgent).count();
        }
        // Spare capacity absorbs a seam crossing; active supports have first claim.
        let limited = self.urgent.len() > self.body_limit;
        plan.bodies[..self.urgent.len()]
            .sort_by_key(|c| (limited && !self.bodies.contains(c), !self.held.contains(c)));
        let limit = if self.body_limit > 4 {
            self.body_limit
                .saturating_sub(4)
                .max(self.urgent.len().min(self.body_limit))
        } else {
            self.body_limit
        };
        let limit = limit.min(plan.bodies.len());
        plan.bodies.truncate(limit);
        plan.under_count = plan.under_count.min(limit);
        if !source.collides {
            plan.bodies.clear();
            plan.under_count = 0;
        }
        if plan.truncated && !self.warned {
            self.warned = true;
            log::warn!(
                "[terrain] /{}: экземпляров больше, чем при загрузке сцены; полными остаются {} ближайших чанков",
                source.path,
                source.capacity
            );
        }
        if let Some(r) = &mut self.regional {
            let keep = |c: &ChunkCoord| {
                plan.bodies.contains(c) || self.urgent.contains(c) || self.probes.contains(c)
            };
            if r.ranges.keys().any(|c| !keep(c)) {
                Arc::make_mut(&mut r.ranges).retain(|c, _| keep(c));
                r.ranges_dirty = true;
            }
        }
        if plan == self.plan {
            return;
        }
        // Чанки под телами читаются первыми, затем ближние к камере вместе со своими соседями.
        let under = plan.bodies.iter().take(plan.under_count).copied();
        let full = plan
            .full
            .iter()
            .flat_map(|&coord| std::iter::once(coord).chain(source.area.neighbors(coord)));
        let mut seen = BTreeSet::new();
        self.order = under
            .chain(full)
            .chain(plan.bodies.iter().copied())
            .filter(|coord| seen.insert(*coord))
            .collect();
        self.region = plan
            .full
            .iter()
            .flat_map(|&coord| std::iter::once(coord).chain(source.area.neighbors(coord)))
            .collect();
        self.plan = plan;
        let mut reads = std::mem::take(&mut self.reads);
        reads.retain(|coord, _| self.needs_data(*coord));
        self.reads = reads;
        let mut arrived = std::mem::take(&mut self.arrived);
        arrived.retain(|coord, _| self.needs_data(*coord));
        self.arrived = arrived;
        self.evict();
    }

    /// Нужны ли распакованные данные чанка: для полных чанков области или для ещё не созданного тела.
    fn needs_data(&self, coord: ChunkCoord) -> bool {
        self.region.contains(&coord) || self.needs_body(coord)
    }

    fn needs_body(&self, coord: ChunkCoord) -> bool {
        !self.bodies.contains(&coord) && self.plan.bodies.contains(&coord)
    }

    fn evict(&mut self) {
        let mut chunks = std::mem::take(&mut self.chunks);
        Arc::make_mut(&mut chunks).retain(|coord, _| self.needs_data(*coord));
        self.chunks = chunks;
        self.seams.retain(|c, _| {
            self.chunks.contains_key(c) || self.bodies.contains(c) || self.partial.contains(c)
        });
        if let Some(r) = &mut self.regional {
            r.full_indices.retain(|c, _| {
                self.chunks.contains_key(c)
                    || self.reads.contains_key(c)
                    || self.arrived.contains_key(c)
            });
        }
    }

    /// Запускает недостающие чтения. Полная очередь ресурсов откладывает их до следующего вызова.
    pub(super) fn start_reads(&mut self, reader: &dyn ChunkReader) -> Vec<ChunkError> {
        self.start_limited(reader, MAX_READS)
    }
    pub(super) fn outstanding(&self) -> usize {
        self.reads.len() + self.arrived.len()
    }
    pub(super) fn start_limited(
        &mut self,
        reader: &dyn ChunkReader,
        mut allowance: usize,
    ) -> Vec<ChunkError> {
        let mut errors = Vec::new();
        for index in 0..self.order.len() {
            if allowance == 0 || self.outstanding() >= MAX_READS {
                break;
            }
            let coord = self.order[index];
            if self.reads.contains_key(&coord)
                || self.arrived.contains_key(&coord)
                || self.chunks.contains_key(&coord)
                || self.failed.contains(&coord)
                || !self.needs_data(coord)
            {
                continue;
            }
            allowance -= 1;
            let path = if let Some(r) = &mut self.regional {
                if let Err(e) = r.check_full(coord) {
                    use super::regional::ReadError;
                    match e {
                        ReadError::Busy => break,
                        ReadError::Failed(e) => errors.push(self.fail(coord, e, false)),
                        ReadError::Stale(e) => errors.push(self.fail(coord, e, true)),
                    }
                    break;
                }
                r.full_path(coord)
            } else {
                self.source.files[&coord].clone()
            };
            match reader.read(&path) {
                Ok(read) => {
                    let started = Instant::now();
                    self.reads.insert(coord, PendingRead { read, started });
                }
                Err(ResourceError::QueueFull) => break,
                Err(error) => errors.push(self.fail(coord, error.to_string(), false)),
            }
        }
        errors
    }

    /// Опрашивает чтения без ожидания. `completed` получает длительность каждого.
    pub(super) fn poll_reads(
        &mut self,
        context: &mut Context<'_>,
        mut completed: impl FnMut(Duration),
    ) -> Vec<ChunkError> {
        let mut done = Vec::new();
        for (coord, pending) in &mut self.reads {
            if let Poll::Ready(result) = pending.read.as_mut().poll(context) {
                completed(pending.started.elapsed());
                done.push((*coord, result));
            }
        }
        let mut errors = Vec::new();
        for (coord, result) in done {
            self.reads.remove(&coord);
            match result {
                Ok(bytes) => {
                    self.arrived.insert(coord, bytes);
                }
                Err(error) => errors.push(self.fail(coord, error.to_string(), false)),
            }
        }
        errors
    }

    /// Декодирует один прочитанный чанк; `None` — нечего. Первым идёт самый нужный.
    pub(super) fn decode_next(&mut self) -> Option<Result<(), ChunkError>> {
        let coord = *self
            .order
            .iter()
            .find(|coord| self.arrived.contains_key(coord))?;
        let bytes = self.arrived.remove(&coord)?;
        Some(match self.decode(coord, &bytes) {
            Ok(chunk) => {
                if let Some(r) = &mut self.regional
                    && self.plan.bodies.contains(&coord)
                {
                    let min = *chunk.height_offsets().iter().min().unwrap();
                    let max = *chunk.height_offsets().iter().max().unwrap();
                    Arc::make_mut(&mut r.ranges).insert(
                        coord,
                        [min, max].map(|q| {
                            (f64::from(chunk.base()) + f64::from(q)) * self.source.desc.height_step
                        }),
                    );
                    r.ranges_dirty = true;
                }
                Arc::make_mut(&mut self.chunks).insert(coord, Arc::new(chunk));
                Ok(())
            }
            Err((message, stale)) => Err(self.fail(coord, message, stale)),
        })
    }

    fn decode(&mut self, coord: ChunkCoord, bytes: &[u8]) -> Result<TerrainChunk, (String, bool)> {
        let chunk =
            TerrainChunk::decode(bytes, coord).map_err(|error| (error.to_string(), false))?;
        let stale = if let Some(r) = &self.regional {
            let index = &r.full_indices[&coord];
            index.entry(coord).unwrap().file_len != bytes.len() as u64
                || r.hierarchy.validate_full(index, &chunk).is_err()
        } else {
            chunk.content_hash() != self.source.hashes[&coord]
        };
        if stale {
            return Err((
                "чанк изменился после построения дальних данных; пересохраните тирейн в редакторе"
                    .to_owned(),
                true,
            ));
        }
        let desc = &self.source.desc;
        desc.validate_chunk(&chunk)
            .map_err(|error| (error.to_string(), false))?;
        let seams = engine_terrain::TerrainSeams::new(&chunk);
        for n in self.source.area.neighbors(coord) {
            if let Some(other) = self.seams.get(&n) {
                seams.validate(other).map_err(|e| (e.to_string(), false))?;
            }
        }
        let neighbors = self
            .source
            .area
            .neighbors(coord)
            .filter_map(|neighbor| Some((neighbor, self.chunks.get(&neighbor)?.as_ref())))
            .chain([(coord, &chunk)])
            .collect();
        desc.validate_seams(&neighbors)
            .map_err(|error| (error.to_string(), false))?;
        self.seams.insert(coord, seams);
        Ok(chunk)
    }

    /// Форма столкновений следующего загруженного чанка, которому нужно тело. Чанк считается
    /// отправленным физике.
    pub(super) fn next_body(&mut self) -> Option<Result<TerrainChunkShape, ChunkError>> {
        let coord = *self
            .plan
            .bodies
            .iter()
            .find(|coord| !self.bodies.contains(coord) && self.chunks.contains_key(coord))?;
        let shape = TerrainChunkShape::from_chunk(&self.chunks[&coord], &self.source.desc);
        Some(match shape {
            Ok(shape) => {
                self.bodies.insert(coord);
                if !self.region.contains(&coord) {
                    Arc::make_mut(&mut self.chunks).remove(&coord);
                }
                Ok(shape)
            }
            Err(error) => {
                Arc::make_mut(&mut self.chunks).remove(&coord);
                if !self.partial.contains(&coord) {
                    self.seams.remove(&coord);
                }
                Err(self.fail(coord, error.to_string(), false))
            }
        })
    }

    /// Подготовленный полный чанк: ближний к камере, у которого загружены все соседи. Чанк
    /// считается отправленным render thread.
    pub(super) fn next_full(
        &mut self,
        format: &Arc<TerrainChunkFormat>,
    ) -> Option<Result<PreparedTerrainChunk, ChunkError>> {
        let occupied = self
            .full
            .values()
            .filter(|chunk| **chunk != FullChunk::Removing)
            .count();
        if occupied >= self.source.capacity {
            return None;
        }
        let source = Arc::clone(&self.source);
        let coord = *self.plan.full.iter().find(|&&coord| {
            !self.full.contains_key(&coord)
                && !self.failed.contains(&coord)
                && self.chunks.contains_key(&coord)
                && source
                    .area
                    .neighbors(coord)
                    .all(|neighbor| self.chunks.contains_key(&neighbor))
        })?;
        let prepared = terrain_chunk_data_from(&source.desc, coord, |coord| {
            self.chunks.get(&coord).map(Arc::as_ref)
        })
        .and_then(|data| {
            PreparedTerrainChunk::new(format, data.coord, &data.render_data())
                .map_err(|error| error.to_string())
        });
        Some(match prepared {
            Ok(prepared) => {
                self.full.insert(coord, FullChunk::Queued);
                Ok(prepared)
            }
            Err(message) => Err(self.fail(coord, message, false)),
        })
    }

    /// Опубликованные чанки, которые больше не нужны, дальние первыми.
    pub(super) fn surplus_full(&self, cameras: &[[f64; 2]]) -> Vec<ChunkCoord> {
        let mut surplus: Vec<_> = self
            .full
            .iter()
            .filter(|(coord, state)| {
                **state == FullChunk::Published && !self.plan.full.contains(coord)
            })
            .map(|(coord, _)| *coord)
            .collect();
        surplus.sort_by(|a, b| {
            let distance = |coord| self.source.area.nearest(coord, cameras);
            distance(*b).total_cmp(&distance(*a)).then(a.cmp(b))
        });
        surplus
    }

    /// Чанки с телами, которые больше не нужны.
    pub(super) fn reconcile(
        &mut self,
        installed: &BTreeSet<ChunkCoord>,
        cached: &BTreeSet<ChunkCoord>,
    ) {
        self.bodies.clone_from(installed);
        self.seams
            .retain(|c, _| cached.contains(c) || self.chunks.contains_key(c));
        self.partial = cached.difference(installed).copied().collect();
    }
    pub(super) fn surplus_bodies(&self) -> Vec<ChunkCoord> {
        self.bodies
            .iter()
            .chain(&self.partial)
            .filter(|coord| !self.plan.bodies.contains(coord) && !self.urgent.contains(coord))
            .copied()
            .collect()
    }

    pub(super) fn bodies_removed(&mut self, coords: &[ChunkCoord]) {
        for coord in coords {
            self.bodies.remove(coord);
            self.partial.insert(*coord);
            // Keep seams until the physics thread confirms removal in reconcile().
        }
    }

    pub(super) fn set_full(&mut self, coord: ChunkCoord, state: Option<FullChunk>) {
        match state {
            Some(state) => self.full.insert(coord, state),
            None => self.full.remove(&coord),
        };
    }

    /// Отмечает чанк ошибочным: повторов нет, остаются дальний вид и ожидающая область физики.
    pub(super) fn fail(&mut self, coord: ChunkCoord, message: String, stale: bool) -> ChunkError {
        self.failed.insert(coord);
        if stale {
            Arc::make_mut(&mut self.stale).insert(coord);
        }
        ChunkError {
            coord,
            message: format!(
                "{}: {message}",
                self.regional
                    .as_ref()
                    .map_or_else(|| self.source.files[&coord].clone(), |r| r.full_path(coord))
            ),
            stale,
        }
    }

    /// Все данные плана прочитаны и декодированы (или завершились ошибкой).
    pub(super) fn is_loaded(&self) -> bool {
        self.order.iter().all(|coord| {
            self.chunks.contains_key(coord)
                || self.failed.contains(coord)
                || !self.needs_data(*coord)
        })
    }

    pub(super) fn counts(&self) -> StreamCounts {
        let full = self.full.values();
        let missing = |coords: &[ChunkCoord], ready: &dyn Fn(&ChunkCoord) -> bool| {
            coords
                .iter()
                .filter(|coord| !ready(coord) && !self.failed.contains(coord))
                .count()
        };
        StreamCounts {
            full: self.regional.as_ref().map_or_else(
                || full.filter(|chunk| **chunk == FullChunk::Published).count(),
                |r| r.installed.values().filter(|&&f| f).count(),
            ),
            queued: missing(&self.plan.full, &|coord| {
                self.full.get(coord) == Some(&FullChunk::Published)
                    || self.regional.as_ref().is_some_and(|r| {
                        r.installed.get(&engine_render::TerrainPageKey {
                            level: 0,
                            coord: [coord.x, coord.z],
                        }) == Some(&true)
                    })
            }) + missing(&self.plan.bodies, &|coord| self.bodies.contains(coord)),
            failed: self.failed.len(),
            bodies: self.bodies.len(),
            decoded: self.chunks.len(),
        }
    }
}

/// Счётчики тирейна для профайлера.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct StreamCounts {
    pub full: usize,
    pub queued: usize,
    pub failed: usize,
    pub bodies: usize,
    /// Распакованные чанки в памяти.
    pub decoded: usize,
}
