//! Загруженные чанки одного тирейна: чтение, декодирование, швы, формы столкновений и подготовка
//! к публикации. Состояние не знает о потоках: его ведут и подготовка сцены, и поток подгрузки.

use super::plan::{Plan, PlanInput, StreamArea};
use engine_physics::{TerrainChunkShape, WorldBounds};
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

pub(crate) struct TerrainState {
    pub source: Arc<TerrainSource>,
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
    warned: bool,
}

impl TerrainState {
    pub(super) fn new(source: Arc<TerrainSource>) -> Self {
        Self {
            source,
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
            warned: false,
        }
    }

    pub(super) fn snapshot(
        &self,
        far: &Arc<engine_terrain::TerrainFar>,
    ) -> engine_script::TerrainSnapshot {
        engine_script::TerrainSnapshot::Streaming {
            far: far.clone(),
            chunks: self.chunks.clone(),
            stale: self.stale.clone(),
        }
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
                matches!(
                    self.full.get(&coord),
                    Some(FullChunk::Queued | FullChunk::Published)
                )
            },
            loaded_bodies: &self.bodies,
        });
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
    }

    /// Запускает недостающие чтения. Полная очередь ресурсов откладывает их до следующего вызова.
    pub(super) fn start_reads(&mut self, reader: &dyn ChunkReader) -> Vec<ChunkError> {
        let mut errors = Vec::new();
        for index in 0..self.order.len() {
            if self.reads.len() + self.arrived.len() >= MAX_READS {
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
            match reader.read(&self.source.files[&coord]) {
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
                Arc::make_mut(&mut self.chunks).insert(coord, Arc::new(chunk));
                Ok(())
            }
            Err((message, stale)) => Err(self.fail(coord, message, stale)),
        })
    }

    fn decode(&self, coord: ChunkCoord, bytes: &[u8]) -> Result<TerrainChunk, (String, bool)> {
        let chunk =
            TerrainChunk::decode(bytes, coord).map_err(|error| (error.to_string(), false))?;
        if chunk.content_hash() != self.source.hashes[&coord] {
            return Err((
                "чанк изменился после построения дальних данных; пересохраните тирейн в редакторе"
                    .to_owned(),
                true,
            ));
        }
        let desc = &self.source.desc;
        desc.validate_chunk(&chunk)
            .map_err(|error| (error.to_string(), false))?;
        let neighbors = self
            .source
            .area
            .neighbors(coord)
            .filter_map(|neighbor| Some((neighbor, self.chunks.get(&neighbor)?.as_ref())))
            .chain([(coord, &chunk)])
            .collect();
        desc.validate_seams(&neighbors)
            .map_err(|error| (error.to_string(), false))?;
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
    pub(super) fn surplus_bodies(&self) -> Vec<ChunkCoord> {
        self.bodies
            .iter()
            .filter(|coord| !self.plan.bodies.contains(coord))
            .copied()
            .collect()
    }

    pub(super) fn bodies_removed(&mut self, coords: &[ChunkCoord]) {
        for coord in coords {
            self.bodies.remove(coord);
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
            message: format!("{}: {message}", self.source.files[&coord]),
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
            full: full.filter(|chunk| **chunk == FullChunk::Published).count(),
            queued: missing(&self.plan.full, &|coord| {
                self.full.get(coord) == Some(&FullChunk::Published)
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
