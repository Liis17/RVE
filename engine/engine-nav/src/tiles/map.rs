//! Навигация сцены для запросов: малая сетка целиком в памяти, большая читается плитками в фоне.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::future::Future;
use std::ops::Range;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::{JoinHandle, Thread, ThreadId};
use std::time::{Duration, Instant};

use glam::DVec3;

use super::format::{NavFile, NavFormatError, NavHeader, check_section, decode_tile};
use super::search::{NavPath, Search, SearchError};
use super::{NavIndex, NavTile};
use crate::{MAX_SEARCH_NODES, NavConfig, PathError};

/// Сетка не больше обоих пределов читается целиком при открытии, а запрос отвечает сразу.
const PRELOAD_BYTES: u64 = 8 * 1024 * 1024;
const PRELOAD_POLYGONS: usize = 16_384;
/// Одновременных чтений плиток.
const MAX_READS: usize = 8;
/// Попыток прочитать плитку.
const MAX_ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(50);
const BUSY_DELAY: Duration = Duration::from_millis(5);
/// Поисков, которые фоновый поток ведёт по очереди.
const MAX_ACTIVE: usize = 4;
/// Запросов, ожидающих очереди.
const MAX_QUEUED: usize = 64;
/// Готовых ответов, ожидающих повторного вызова.
const MAX_RESULTS: usize = 128;
/// Пачек шагов, которые запрос делает на вызывающем потоке.
const INLINE_TURNS: usize = 8;

/// Почему диапазон не прочитан.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NavReadError {
    /// Источник занят; чтение повторится и не считается ошибкой.
    Busy,
    Failed(String),
}

pub type NavRead = Pin<Box<dyn Future<Output = Result<Vec<u8>, NavReadError>> + Send>>;

/// Источник диапазонов файла `.rvenav`. `read` не должен ждать данных: ожидание выполняет future.
pub trait NavReader: Send + Sync {
    fn read(&self, range: Range<u64>) -> NavRead;
}

#[derive(Clone, Copy, Debug)]
pub struct NavMapOptions {
    /// Наибольший объём разобранных плиток в памяти.
    pub cache_bytes: usize,
    /// Разрешает прочитать малую сетку целиком при открытии.
    pub preload: bool,
}

impl Default for NavMapOptions {
    fn default() -> Self {
        Self {
            cache_bytes: 64 * 1024 * 1024,
            preload: true,
        }
    }
}

/// Счётчики чтения и поиска.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NavMapStats {
    pub index_bytes: usize,
    pub cached_bytes: usize,
    pub peak_cached_bytes: usize,
    pub cached_tiles: usize,
    pub peak_cached_tiles: usize,
    pub reads: u64,
    pub read_bytes: u64,
    /// Раскрытия всех запросов.
    pub expansions: u64,
    /// Запросы без ответа.
    pub pending: usize,
}

/// Почему путь не получен.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavQueryError {
    Path(PathError),
    /// Ответа ещё нет или нужная часть сетки не прочитана; тот же запрос можно повторить.
    Unavailable,
}

impl From<SearchError> for NavQueryError {
    fn from(error: SearchError) -> Self {
        match error {
            SearchError::Path(error) => Self::Path(error),
            SearchError::Unavailable => Self::Unavailable,
        }
    }
}

type Answer = Result<NavPath, NavQueryError>;
type SearchFuture = Pin<Box<dyn Future<Output = Result<NavPath, SearchError>> + Send>>;
type Key = [u64; 6];

#[derive(Default)]
struct TileCache {
    tiles: HashMap<u32, (Arc<NavTile>, u64)>,
    order: BTreeMap<u64, u32>,
    clock: u64,
    bytes: usize,
    peak: usize,
    peak_tiles: usize,
}

impl TileCache {
    fn get(&mut self, tile: u32) -> Option<Arc<NavTile>> {
        let (data, used) = self.tiles.get_mut(&tile)?;
        self.order.remove(used);
        self.clock += 1;
        *used = self.clock;
        self.order.insert(self.clock, tile);
        Some(data.clone())
    }

    /// Освобождает место под `tile`, затем добавляет её; единственная плитка остаётся всегда.
    fn insert(&mut self, tile: u32, data: Arc<NavTile>, limit: usize) {
        let bytes = data.memory();
        while self.bytes + bytes > limit
            && let Some((_, oldest)) = self.order.pop_first()
        {
            let (data, _) = self
                .tiles
                .remove(&oldest)
                .expect("the use order lists cached tiles");
            self.bytes -= data.memory();
        }
        self.clock += 1;
        self.order.insert(self.clock, tile);
        self.tiles.insert(tile, (data, self.clock));
        self.bytes += bytes;
        self.peak = self.peak.max(self.bytes);
        self.peak_tiles = self.peak_tiles.max(self.tiles.len());
    }
}

struct Queued {
    key: Key,
    search: SearchFuture,
    /// Плитка, без которой фоновый поток не может продолжить поиск.
    missing: Option<u32>,
}

#[derive(Default)]
struct State {
    cache: TileCache,
    /// Плитки, которых не хватило поиску; забирает фоновый поток.
    wanted: Vec<u32>,
    /// Плитки в очереди чтения.
    loading: HashSet<u32>,
    failed: HashSet<u32>,
    /// Ожидающие своей очереди и отложенные до чтения плитки.
    queue: VecDeque<Queued>,
    /// Отложенный поиск, который фоновый поток взял из очереди на один шаг; место за ним остаётся.
    borrowed: usize,
    /// Плитка, которой не хватило последнему поиску фонового потока.
    missing: Option<u32>,
    /// Запросы без ответа, включая начатые на вызывающих потоках: повторно ли их спрашивали и время последнего вызова.
    requests: HashMap<Key, (bool, u64)>,
    results: HashMap<Key, (Answer, u64)>,
    clock: u64,
    reads: u64,
    read_bytes: u64,
    /// Фоновый поток завершён или завершается: новых ответов не будет.
    stopped: bool,
}

/// Состояние, общее для вызывающих потоков, поисков и фонового чтения.
pub(super) struct Shared {
    pub config: NavConfig,
    pub index: NavIndex,
    /// Поиск сразу по полигонам: вся сетка в памяти и укладывается в лимит раскрытий.
    pub direct: bool,
    preloaded: Vec<Arc<NavTile>>,
    cache_bytes: usize,
    expansions: AtomicU64,
    /// Фоновый поток большой сетки.
    worker: OnceLock<ThreadId>,
    state: Mutex<State>,
}

impl Shared {
    pub fn poll_tile(&self, tile: u32) -> Poll<Result<Arc<NavTile>, ()>> {
        if let Some(data) = self.preloaded.get(tile as usize) {
            return Poll::Ready(Ok(data.clone()));
        }
        let mut state = self.lock();
        if let Some(data) = state.cache.get(tile) {
            return Poll::Ready(Ok(data));
        }
        if state.failed.contains(&tile) {
            return Poll::Ready(Err(()));
        }
        if state.loading.insert(tile) {
            state.wanted.push(tile);
        }
        if self.on_worker() {
            state.missing = Some(tile);
        }
        Poll::Pending
    }

    /// Готово на фоновом потоке, а у сетки целиком в памяти — на любом.
    pub fn poll_background(&self) -> Poll<()> {
        if self.direct || self.on_worker() {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    }

    fn on_worker(&self) -> bool {
        self.worker.get() == Some(&std::thread::current().id())
    }

    /// Останавливает поиски. Поиск в очереди сам владеет `Shared`, поэтому очередь освобождается
    /// явно, а сами поиски — после снятия блокировки.
    fn stop(&self) {
        let queue = {
            let mut state = self.lock();
            state.stopped = true;
            state.requests.clear();
            std::mem::take(&mut state.queue)
        };
        drop(queue);
    }

    pub fn count_expansion(&self) {
        self.expansions.fetch_add(1, Ordering::Relaxed);
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Навигационная сетка одной загрузки сцены. Ответы и чтения не переживают её удаление.
pub struct NavMap {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for NavMap {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("NavMap")
            .field("tiles", &self.shared.index.tiles.len())
            .field("streaming", &self.is_streaming())
            .finish()
    }
}

impl NavHeader {
    /// Читает заголовок, ожидая данные на вызывающем потоке.
    pub fn read(reader: &dyn NavReader) -> Result<Self, NavFormatError> {
        Self::parse(&read_now(reader, 0..Self::SIZE as u64)?)
    }
}

impl NavMap {
    /// Читает индекс и, если сетка мала, все плитки. Ожидает данные на вызывающем потоке.
    pub fn open(
        reader: Arc<dyn NavReader>,
        header: NavHeader,
        options: NavMapOptions,
    ) -> Result<Self, NavFormatError> {
        let file = NavFile::parse(header, &read_now(&*reader, header.index_range())?)?;
        let polygons = file.polygon_count();
        let index = file.index;
        let nav_bytes: u64 = index.tiles.iter().map(|tile| u64::from(tile.nav.len)).sum();
        let mut preloaded = Vec::new();
        if options.preload && polygons <= PRELOAD_POLYGONS && nav_bytes <= PRELOAD_BYTES {
            preloaded = preload(&*reader, &index)?;
            if preloaded.iter().map(|tile| tile.memory()).sum::<usize>() > options.cache_bytes {
                preloaded.clear();
            }
        }
        let shared = Arc::new(Shared {
            config: header.config,
            index,
            direct: !preloaded.is_empty(),
            preloaded,
            cache_bytes: options.cache_bytes,
            expansions: AtomicU64::new(0),
            worker: OnceLock::new(),
            state: Mutex::default(),
        });
        let worker = (!shared.direct).then(|| {
            let shared = shared.clone();
            std::thread::Builder::new()
                .name("rve-navigation".to_owned())
                .spawn(move || Worker::new(shared, reader).run())
        });
        Ok(Self {
            shared,
            worker: worker
                .transpose()
                .map_err(|error| NavFormatError::Io(error.kind()))?,
        })
    }

    /// Параметры запекания сетки текущей сцены.
    pub fn config(&self) -> NavConfig {
        self.shared.config
    }

    /// Плитки читаются по мере запросов.
    pub fn is_streaming(&self) -> bool {
        self.worker.is_some()
    }

    /// Ищет путь, не ожидая чтения. Пока ответа нет, возвращает
    /// [`NavQueryError::Unavailable`]; повторный вызов с теми же точками забирает ответ.
    pub fn find_path(&self, from: DVec3, to: DVec3) -> Answer {
        match self.poll_path(from, to) {
            Poll::Ready(answer) => answer,
            Poll::Pending => Err(NavQueryError::Unavailable),
        }
    }

    /// Пока поиск идёт, возвращает [`Poll::Pending`]. Повторите вызов с теми же точками.
    /// В готовом ответе [`NavQueryError::Unavailable`] означает окончательный отказ.
    pub fn poll_path(&self, from: DVec3, to: DVec3) -> Poll<Answer> {
        let Some(worker) = &self.worker else {
            let mut search = self.search(from, to);
            let mut context = Context::from_waker(Waker::noop());
            loop {
                // Плитки в памяти: поиск прерывается только ради других запросов.
                if let Poll::Ready(answer) = search.as_mut().poll(&mut context) {
                    return Poll::Ready(answer.map_err(Into::into));
                }
            }
        };
        let [a, b, c] = from.to_array().map(f64::to_bits);
        let [d, e, f] = to.to_array().map(f64::to_bits);
        let key = [a, b, c, d, e, f];
        {
            let mut state = self.shared.lock();
            state.clock += 1;
            let clock = state.clock;
            if let Some((answer, used)) = state.results.get_mut(&key) {
                *used = clock;
                return Poll::Ready(answer.clone());
            }
            if let Some(request) = state.requests.get_mut(&key) {
                *request = (true, clock);
                return Poll::Pending;
            }
            if state.stopped {
                return Poll::Ready(Err(NavQueryError::Unavailable));
            }
            // Запись появляется до поиска: тот же запрос с другого потока его не повторит.
            state.requests.insert(key, (false, clock));
        }
        let mut search = self.search(from, to);
        let flag = Arc::new(WakeFlag::default());
        let waker = Waker::from(flag.clone());
        for _ in 0..INLINE_TURNS {
            if let Poll::Ready(answer) = search.as_mut().poll(&mut Context::from_waker(&waker)) {
                let answer = answer.map_err(NavQueryError::from);
                self.shared.lock().finish(key, answer.clone());
                return Poll::Ready(answer);
            }
            if !flag.woken.swap(false, Ordering::Relaxed) {
                break;
            }
        }
        let dropped = self.shared.lock().enqueue(Queued {
            key,
            search,
            missing: None,
        });
        drop(dropped);
        worker.thread().unpark();
        Poll::Pending
    }

    pub fn stats(&self) -> NavMapStats {
        let state = self.shared.lock();
        let preloaded = &self.shared.preloaded;
        let loaded: usize = preloaded.iter().map(|tile| tile.memory()).sum();
        NavMapStats {
            index_bytes: self.shared.index.memory(),
            cached_bytes: loaded + state.cache.bytes,
            peak_cached_bytes: loaded + state.cache.peak,
            cached_tiles: preloaded.len() + state.cache.tiles.len(),
            peak_cached_tiles: preloaded.len() + state.cache.peak_tiles,
            reads: state.reads,
            read_bytes: state.read_bytes,
            expansions: self.shared.expansions.load(Ordering::Relaxed),
            pending: state.requests.len(),
        }
    }

    #[cfg(test)]
    pub(super) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn search(&self, from: DVec3, to: DVec3) -> SearchFuture {
        Box::pin(Search::new(self.shared.clone(), MAX_SEARCH_NODES).find_path(from, to))
    }
}

impl Drop for NavMap {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.shared.stop();
            worker.thread().unpark();
            // Поток не ждёт данных внутри шага, поэтому завершается сразу.
            let _ = worker.join();
        }
    }
}

impl State {
    /// Ставит зарегистрированный запрос в очередь; возвращает поиск, который больше не нужен.
    fn enqueue(&mut self, request: Queued) -> Option<Queued> {
        if self.stopped {
            self.requests.remove(&request.key);
            return Some(request);
        }
        let mut dropped = None;
        if self.queue.len() + self.borrowed == MAX_QUEUED {
            // Дольше всех не спрашивали: вероятно, ответ уже не нужен.
            let oldest = (0..self.queue.len())
                .min_by_key(|&index| self.requests[&self.queue[index].key].1)
                .expect("the queue is full");
            dropped = self.queue.remove(oldest);
            if let Some(dropped) = &dropped {
                self.requests.remove(&dropped.key);
            }
        }
        self.queue.push_back(request);
        dropped
    }

    /// Есть ли в очереди поиск, который можно продолжить без чтения.
    fn has_ready(&self) -> bool {
        self.queue.iter().any(|request| request.missing.is_none())
    }

    /// Поиск, который не ждёт чтения. Сначала запросы, которые спрашивали повторно: их ответ
    /// точно ждут.
    fn dequeue(&mut self) -> Option<Queued> {
        let ready = |index: &usize| self.queue[*index].missing.is_none();
        let next = (0..self.queue.len())
            .filter(ready)
            .find(|&index| self.requests[&self.queue[index].key].0)
            .or_else(|| (0..self.queue.len()).find(ready))?;
        self.queue.remove(next)
    }

    fn finish(&mut self, key: Key, answer: Answer) {
        self.requests.remove(&key);
        if self.stopped {
            return;
        }
        if self.results.len() == MAX_RESULTS
            && let Some(oldest) = self
                .results
                .iter()
                .min_by_key(|(_, (_, used))| *used)
                .map(|(key, _)| *key)
        {
            self.results.remove(&oldest);
        }
        self.clock += 1;
        self.results.insert(key, (answer, self.clock));
    }
}

struct TileRead {
    tile: u32,
    attempt: u32,
    future: NavRead,
}

struct Waiting {
    tile: u32,
    attempt: u32,
    not_before: Instant,
}

/// Фоновый поток: читает плитки и по очереди продвигает поиски.
struct Worker {
    shared: Arc<Shared>,
    reader: Arc<dyn NavReader>,
    active: Vec<Queued>,
    reads: Vec<TileRead>,
    waiting: Vec<Waiting>,
}

impl Drop for Worker {
    /// Действует и при аварийном выходе потока: запросы не должны ждать ответа, которого не будет.
    fn drop(&mut self) {
        self.shared.stop();
    }
}

impl Worker {
    fn new(shared: Arc<Shared>, reader: Arc<dyn NavReader>) -> Self {
        Self {
            shared,
            reader,
            active: Vec::new(),
            reads: Vec::new(),
            waiting: Vec::new(),
        }
    }

    fn run(mut self) {
        let flag = Arc::new(WakeFlag {
            thread: Some(std::thread::current()),
            ..WakeFlag::default()
        });
        let waker = Waker::from(flag.clone());
        let mut context = Context::from_waker(&waker);
        let _ = self.shared.worker.set(std::thread::current().id());
        loop {
            {
                let mut state = self.shared.lock();
                if state.stopped {
                    return;
                }
                let now = Instant::now();
                self.waiting
                    .extend(state.wanted.drain(..).map(|tile| Waiting {
                        tile,
                        attempt: 1,
                        not_before: now,
                    }));
                // Поиск, который ждёт чтения, уступает место готовому и сам остаётся в очереди.
                while let Some(slot) = self.free_slot()
                    && let Some(request) = state.dequeue()
                {
                    match self.active.get_mut(slot) {
                        Some(waiting) => {
                            state.queue.push_back(std::mem::replace(waiting, request));
                        }
                        None => self.active.push(request),
                    }
                }
            }
            self.start_reads();
            self.poll_reads(&mut context);
            self.poll_searches(&mut context);
            if flag.woken.swap(false, Ordering::Acquire) {
                continue;
            }
            {
                let state = self.shared.lock();
                let idle = self.free_slot().is_some() && state.has_ready();
                if idle || state.stopped || !state.wanted.is_empty() {
                    continue;
                }
            }
            let retry = if self.reads.len() < MAX_READS {
                self.waiting.iter().map(|waiting| waiting.not_before).min()
            } else {
                None
            };
            match retry {
                Some(at) => {
                    std::thread::park_timeout(at.saturating_duration_since(Instant::now()));
                }
                None => std::thread::park(),
            }
        }
    }

    /// Свободное место или место поиска, который ждёт чтения.
    fn free_slot(&self) -> Option<usize> {
        if self.active.len() < MAX_ACTIVE {
            return Some(self.active.len());
        }
        self.active
            .iter()
            .position(|request| request.missing.is_some())
    }

    fn start_reads(&mut self) {
        let now = Instant::now();
        while self.reads.len() < MAX_READS
            && let Some(next) = self
                .waiting
                .iter()
                .position(|waiting| waiting.not_before <= now)
        {
            let Waiting { tile, attempt, .. } = self.waiting.remove(next);
            let range = self.shared.index.tiles[tile as usize].nav.range();
            self.reads.push(TileRead {
                tile,
                attempt,
                future: self.reader.read(range),
            });
        }
    }

    fn poll_reads(&mut self, context: &mut Context<'_>) {
        let mut index = 0;
        while index < self.reads.len() {
            let Poll::Ready(result) = self.reads[index].future.as_mut().poll(context) else {
                index += 1;
                continue;
            };
            let TileRead { tile, attempt, .. } = self.reads.remove(index);
            if result == Err(NavReadError::Busy) {
                self.retry(tile, attempt, BUSY_DELAY);
                continue;
            }
            let decoded = result
                .map_err(|error| match error {
                    NavReadError::Failed(message) => message,
                    NavReadError::Busy => unreachable!("busy reads are retried above"),
                })
                .and_then(|bytes| {
                    let mut state = self.shared.lock();
                    state.reads += 1;
                    state.read_bytes += bytes.len() as u64;
                    drop(state);
                    load_tile(&self.shared.index, tile, &bytes).map_err(|error| error.to_string())
                });
            match decoded {
                Ok(data) => {
                    let mut state = self.shared.lock();
                    state.loading.remove(&tile);
                    let limit = self.shared.cache_bytes;
                    state.cache.insert(tile, Arc::new(data), limit);
                    drop(state);
                    // Ожидающий поиск получает плитку раньше, чем её вытеснит следующая.
                    self.poll_searches(context);
                    self.poll_waiting(tile, context);
                }
                Err(_) if attempt < MAX_ATTEMPTS => {
                    self.retry(tile, attempt + 1, RETRY_DELAY * attempt);
                }
                Err(error) => {
                    let info = &self.shared.index.tiles[tile as usize];
                    log::warn!(
                        "[navigation] tile {} {} is unavailable after {MAX_ATTEMPTS} attempts: \
                         {error}",
                        info.x,
                        info.z
                    );
                    let mut state = self.shared.lock();
                    state.loading.remove(&tile);
                    state.failed.insert(tile);
                    drop(state);
                    self.poll_searches(context);
                    self.poll_waiting(tile, context);
                }
            }
        }
    }

    fn retry(&mut self, tile: u32, attempt: u32, delay: Duration) {
        self.waiting.push(Waiting {
            tile,
            attempt,
            not_before: Instant::now() + delay,
        });
    }

    fn poll_searches(&mut self, context: &mut Context<'_>) {
        let shared = &self.shared;
        self.active
            .retain_mut(|request| !poll_search(shared, request, context));
    }

    /// Делает по шагу поисков из очереди, которые ждали `tile`.
    fn poll_waiting(&mut self, tile: u32, context: &mut Context<'_>) {
        loop {
            let mut request = {
                let mut state = self.shared.lock();
                let waits = |request: &Queued| request.missing == Some(tile);
                let Some(index) = state.queue.iter().position(waits) else {
                    return;
                };
                state.borrowed = 1;
                state.queue.remove(index).expect("the index was just found")
            };
            let done = poll_search(&self.shared, &mut request, context);
            let mut state = self.shared.lock();
            state.borrowed = 0;
            if !done && !state.stopped {
                state.queue.push_back(request);
            } else {
                // Поиск освобождается без блокировки.
                drop(state);
            }
        }
    }
}

/// Продолжает поиск на фоновом потоке; `true`, если ответ готов.
fn poll_search(shared: &Shared, request: &mut Queued, context: &mut Context<'_>) -> bool {
    shared.lock().missing = None;
    let Poll::Ready(answer) = request.search.as_mut().poll(context) else {
        request.missing = shared.lock().missing;
        return false;
    };
    shared
        .lock()
        .finish(request.key, answer.map_err(Into::into));
    true
}

fn load_tile(index: &NavIndex, tile: u32, bytes: &[u8]) -> Result<NavTile, NavFormatError> {
    check_section(&index.tiles[tile as usize].nav, bytes)?;
    decode_tile(bytes, index, tile)
}

fn preload(reader: &dyn NavReader, index: &NavIndex) -> Result<Vec<Arc<NavTile>>, NavFormatError> {
    let mut tiles = Vec::with_capacity(index.tiles.len());
    for batch in index.tiles.chunks(MAX_READS) {
        let reads: Vec<_> = batch
            .iter()
            .map(|tile| (tile.nav.range(), reader.read(tile.nav.range())))
            .collect();
        for (range, read) in reads {
            let bytes = wait(reader, range, read)?;
            tiles.push(Arc::new(load_tile(index, tiles.len() as u32, &bytes)?));
        }
    }
    Ok(tiles)
}

fn read_now(reader: &dyn NavReader, range: Range<u64>) -> Result<Vec<u8>, NavFormatError> {
    wait(reader, range.clone(), reader.read(range))
}

/// Ожидает чтение на текущем потоке и повторяет его, пока источник занят.
fn wait(
    reader: &dyn NavReader,
    range: Range<u64>,
    mut read: NavRead,
) -> Result<Vec<u8>, NavFormatError> {
    let waker = Waker::from(Arc::new(WakeFlag {
        thread: Some(std::thread::current()),
        ..WakeFlag::default()
    }));
    loop {
        match read.as_mut().poll(&mut Context::from_waker(&waker)) {
            Poll::Pending => std::thread::park(),
            Poll::Ready(Err(NavReadError::Busy)) => {
                std::thread::sleep(BUSY_DELAY);
                read = reader.read(range.clone());
            }
            Poll::Ready(Err(NavReadError::Failed(message))) => {
                log::warn!("[navigation] {message}");
                return Err(NavFormatError::Io(std::io::ErrorKind::Other));
            }
            Poll::Ready(Ok(bytes)) => return Ok(bytes),
        }
    }
}

/// Запоминает пробуждение и будит поток, если он задан.
#[derive(Default)]
struct WakeFlag {
    woken: AtomicBool,
    thread: Option<Thread>,
}

impl Wake for WakeFlag {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::Release);
        if let Some(thread) = &self.thread {
            thread.unpark();
        }
    }
}
