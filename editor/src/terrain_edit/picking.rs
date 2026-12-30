//! Nonblocking exact picks and marker queries. Replies live in the requesting
//! immutable version. A late reply after Undo cannot complete a later pick.
use super::{EditorTerrain, Pages};
use engine_terrain::{ChunkCoord, SurfacePoint, TerrainChunk};
use glam::DVec3;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, OnceLock, Weak},
    task::Poll,
};

#[derive(Clone, Copy, Debug, PartialEq)]
struct Ray {
    origin: DVec3,
    direction: DVec3,
    max_t: f64,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hit {
    pub distance: f64,
    pub point: DVec3,
    pub coord: ChunkCoord,
}
type Answer = Result<Option<Hit>, String>;

#[derive(Default, Debug)]
pub(super) struct Queries {
    loading: BTreeSet<ChunkCoord>,
    errors: BTreeMap<ChunkCoord, String>,
    rays: Vec<Ray>,
    answers: VecDeque<(Ray, Answer)>,
    changed: bool,
}

#[derive(Default, Debug)]
pub(super) struct Queue(OnceLock<flume::Sender<(Weak<Pages>, Job)>>);
#[derive(Debug)]
enum Job {
    Chunk(ChunkCoord),
    Ray(Ray),
}
impl Queue {
    fn push(&self, pages: &Arc<Pages>, job: Job) -> bool {
        let tx = self.0.get_or_init(|| {
            let (tx, rx) = flume::bounded::<(Weak<Pages>, Job)>(16);
            std::thread::spawn(move || {
                while let Ok((owner, job)) = rx.recv() {
                    let Some(p) = owner.upgrade() else {
                        continue;
                    };
                    match job {
                        Job::Chunk(c) => {
                            let result = p.read(c);
                            let mut q = p.queries.lock().unwrap();
                            q.loading.remove(&c);
                            if let Err(e) = result
                                && q.errors.len() < 32
                            {
                                q.errors.insert(c, e);
                            }
                            q.changed = true;
                        }
                        Job::Ray(ray) => {
                            let mut answer = Ok(None);
                            p.area.visit_ray(
                                [ray.origin.x, ray.origin.z],
                                [ray.direction.x, ray.direction.z],
                                ray.max_t,
                                |c| {
                                    if owner.strong_count() <= 1 {
                                        return false;
                                    }
                                    match p.read(c) {
                                        Ok(chunk) => {
                                            if let Some(hit) = intersect(&p, &chunk, ray) {
                                                answer = Ok(Some(hit));
                                                return false;
                                            }
                                            true
                                        }
                                        Err(e) => {
                                            answer = Err(e);
                                            false
                                        }
                                    }
                                },
                            );
                            let mut q = p.queries.lock().unwrap();
                            q.rays.retain(|r| *r != ray);
                            q.answers.truncate(31);
                            q.answers.push_front((ray, answer));
                            q.changed = true;
                        }
                    }
                }
            });
            tx
        });
        tx.try_send((Arc::downgrade(pages), job)).is_ok()
    }
}
fn intersect(pages: &Pages, chunk: &TerrainChunk, ray: Ray) -> Option<Hit> {
    let (distance, point) = chunk.raycast(pages.desc(), ray.origin, ray.direction, ray.max_t)?;
    Some(Hit {
        distance,
        point,
        coord: chunk.coord(),
    })
}
impl Pages {
    pub fn request(self: &Arc<Self>, c: ChunkCoord) -> Result<Option<Arc<TerrainChunk>>, String> {
        if !self.contains(c) {
            return Err(format!("terrain chunk {c} is outside coverage"));
        }
        if let Some(chunk) = self.resident(c) {
            return Ok(Some(chunk));
        }
        let mut q = self.queries.lock().unwrap();
        if let Some(e) = q.errors.get(&c) {
            return Err(e.clone());
        }
        if !q.loading.contains(&c) && self.queue.push(self, Job::Chunk(c)) {
            q.loading.insert(c);
        }
        Ok(None)
    }
    fn ray(self: &Arc<Self>, ray: Ray) -> Poll<Answer> {
        {
            let q = self.queries.lock().unwrap();
            if let Some((_, result)) = q.answers.iter().find(|(r, _)| *r == ray) {
                return Poll::Ready(result.clone());
            }
            if q.rays.contains(&ray) {
                return Poll::Pending;
            }
        }
        // Fast path for the current tool window. Longer or cold rays go to the worker.
        let mut count = 0;
        let mut result = Poll::Ready(Ok(None));
        self.area.visit_ray(
            [ray.origin.x, ray.origin.z],
            [ray.direction.x, ray.direction.z],
            ray.max_t,
            |c| {
                count += 1;
                if count <= 4
                    && let Some(chunk) = self.resident(c)
                {
                    if let Some(hit) = intersect(self, &chunk, ray) {
                        result = Poll::Ready(Ok(Some(hit)));
                        return false;
                    }
                    return true;
                }
                result = Poll::Pending;
                false
            },
        );
        if result.is_pending() {
            let mut q = self.queries.lock().unwrap();
            if self.queue.push(self, Job::Ray(ray)) {
                q.rays.push(ray);
            }
        }
        result
    }
    pub fn pending(&self) -> bool {
        let mut q = self.queries.lock().unwrap();
        std::mem::take(&mut q.changed) || !q.loading.is_empty() || !q.rays.is_empty()
    }
    pub(super) fn retry_queries(&self) {
        let mut q = self.queries.lock().unwrap();
        q.errors.clear();
        q.answers.clear();
    }
}
impl EditorTerrain {
    pub fn sample<R>(
        &self,
        c: ChunkCoord,
        read: impl FnOnce(&TerrainChunk) -> R,
    ) -> Result<Option<R>, String> {
        if let Some(p) = self.pages() {
            return Ok(p.request(c)?.map(|v| read(&v)));
        }
        Ok(self.small().unwrap().chunk(c).map(read))
    }
    pub fn local_height(&self, x: f64, z: f64) -> Poll<Result<Option<f64>, String>> {
        let Some(p) = self.pages() else {
            return Poll::Ready(Ok(self.small().unwrap().height_at(x, z)));
        };
        let Some(point) = SurfacePoint::locate_exact(
            [0.; 3],
            x,
            z,
            self.desc().cell_size,
            self.desc().height_step,
            |c| p.contains(c),
        ) else {
            return Poll::Ready(Ok(None));
        };
        match p.request(point.coord()) {
            Ok(Some(chunk)) => Poll::Ready(Ok(point.exact(&chunk).map(|surface| surface.height))),
            Ok(None) => Poll::Pending,
            Err(error) => Poll::Ready(Err(error)),
        }
    }
    pub fn raycast(&self, origin: DVec3, direction: DVec3, max_t: f64) -> Poll<Answer> {
        if let Some(p) = self.pages() {
            return p.ray(Ray {
                origin,
                direction,
                max_t,
            });
        }
        Poll::Ready(Ok(self
            .small()
            .unwrap()
            .raycast(origin, direction, max_t)
            .and_then(|(distance, point)| {
                let coord = SurfacePoint::locate_exact(
                    [0.; 3],
                    point.x,
                    point.z,
                    self.desc().cell_size,
                    self.desc().height_step,
                    |c| self.data().contains(c),
                )?
                .coord();
                Some(Hit {
                    distance,
                    point,
                    coord,
                })
            })))
    }
}
