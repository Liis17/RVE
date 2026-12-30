//! One terrain plan per virtual manifest. All owners contribute to the
//! format decision before any chunk is opened or derived file is staged.

use super::snapshot::{Revision, Snapshot};
use super::{
    AssetSources, AssetUsage, BuildError, Owner, ResourceHandle, TempDir, VirtualPath, World,
    extension_is, read_asset_text, resource_error,
};
use engine_nav_scene::{TerrainReadError, TerrainSource};
use engine_physics::{MAX_TERRAIN_BODIES, PhysicsSceneError, object_world_transform};
use engine_render::{TerrainHierarchyBudget, validate_terrain_chunk_bounds};
use engine_terrain::{
    ChunkCoord, MAX_FAR_CHUNKS, MAX_STREAMED_CHUNK_BYTES, TerrainChunk, TerrainCoverage,
    TerrainDesc, TerrainError, TerrainFarBuilder, TerrainFoliageKind,
};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Default)]
pub(super) struct Terrains {
    plans: BTreeMap<VirtualPath, Plan>,
    stems: BTreeMap<VirtualPath, VirtualPath>,
    pub files: BTreeMap<VirtualPath, Option<PathBuf>>,
    pub temp: Option<TempDir>,
}

struct Plan {
    coverage: TerrainCoverage<'static>,
    owners: BTreeSet<(Owner, Option<String>)>,
    legacy: bool,
    server_streamed: bool,
    size: [u32; 2],
    digest: [u8; 32],
}

fn input(path: &VirtualPath, error: impl std::fmt::Display) -> BuildError {
    BuildError::input(format!("манифест тирейна /{path}: {error}"))
}

fn chunk_path(path: &VirtualPath, c: ChunkCoord) -> Result<VirtualPath, BuildError> {
    TerrainDesc::chunk_path(path, c).map_err(|e| input(path, e))
}

fn chunk_error(path: &VirtualPath, coord: Option<ChunkCoord>, error: TerrainError) -> BuildError {
    let label = |c| chunk_path(path, c).map_or_else(|_| format!("{c:?}"), |p| format!("/{p}"));
    let files = match error {
        TerrainError::SeamMismatch { a, b } => format!("{} и {}", label(a), label(b)),
        _ => coord.map(label).unwrap_or_default(),
    };
    input(path, format!("{files}: {error}"))
}

impl Terrains {
    pub fn register(
        &mut self,
        sources: &AssetSources<'_>,
        snapshot: &mut Snapshot,
        path: &VirtualPath,
        owner: &Owner,
        archive: Option<&str>,
    ) -> Result<TerrainCoverage<'static>, BuildError> {
        if !self.plans.contains_key(path) {
            let stem = TerrainDesc::manifest_stem(path).map_err(|e| input(path, e))?;
            let journal = VirtualPath::parse(&format!("{stem}.chunks/.save-journal"))
                .map_err(|e| input(path, e))?;
            snapshot
                .watch_journal(sources.assets_dir, journal)
                .map_err(|e| e.context(format!("манифест тирейна /{path}")))?;
            let source = read_asset_text(sources, path, "манифест тирейна")?;
            snapshot.record(path, Revision::of(source.as_bytes()))?;
            let desc = TerrainDesc::from_toml(&source).map_err(|e| input(path, e))?;
            let far = TerrainDesc::far_path(path).map_err(|e| input(path, e))?;
            if let Some(previous) = self.stems.insert(far.clone(), path.clone()) {
                return Err(input(
                    path,
                    format!("путь /{far} также принадлежит /{previous}"),
                ));
            }
            self.plans.insert(
                path.clone(),
                Plan {
                    coverage: TerrainCoverage::owned(desc).map_err(|e| input(path, e))?,
                    owners: BTreeSet::new(),
                    legacy: false,
                    server_streamed: false,
                    size: [0; 2],
                    digest: [0; 32],
                },
            );
        }
        let plan = self.plans.get_mut(path).unwrap();
        plan.owners
            .insert((owner.clone(), archive.map(str::to_owned)));
        Ok(plan.coverage.clone())
    }

    pub fn maps(&mut self, path: &VirtualPath, size: [u32; 2]) {
        self.plans.get_mut(path).unwrap().size = size;
    }

    pub fn scene(
        &mut self,
        scene: &VirtualPath,
        world: &World,
        graphical: bool,
        server: bool,
        parts: &BTreeMap<VirtualPath, usize>,
    ) -> Result<(), BuildError> {
        let mut counts = BTreeMap::<&VirtualPath, usize>::new();
        let mut bodies = 0;
        let mut eager = 0;
        for object in world.objects() {
            let Some(component) = &object.terrain else {
                continue;
            };
            let path = &component.terrain;
            let count = counts.entry(path).or_default();
            *count += 1;
            let Some(plan) = self.plans.get(path) else {
                return Err(input(path, format!("не найден в сцене /{scene}")));
            };
            if server {
                let chunks = plan.coverage.description().chunks.len();
                if *count == 1 {
                    eager += chunks;
                }
                if component.collides && world.active_in_hierarchy(object.handle) == Some(true) {
                    match object_world_transform(world, object.handle) {
                        Ok(_) => bodies += chunks,
                        Err(PhysicsSceneError::OutsideWorld(_)) => {}
                        Err(e) => return Err(input(path, e)),
                    }
                }
            }
        }
        if eager > MAX_FAR_CHUNKS || bodies > MAX_TERRAIN_BODIES {
            // The strictest consumer wins even if an eager scene was seen first.
            for path in counts.keys() {
                self.plans.get_mut(*path).unwrap().server_streamed = true;
            }
        }
        if graphical {
            let resources = counts.len();
            for (path, instances) in counts {
                let plan = self.plans.get_mut(path).unwrap();
                let desc = plan.coverage.description();
                let lod = desc
                    .render
                    .clone()
                    .unwrap_or_default()
                    .resolve(desc.cell_size)
                    .lod_base_distance;
                let budget = TerrainHierarchyBudget::for_scene(resources, instances);
                if let Err(error) = budget.preflight(
                    desc.chunks.len(),
                    lod,
                    plan.size,
                    desc.layers.len(),
                    foliage(desc, parts)?,
                ) {
                    if desc.chunks.len() > MAX_FAR_CHUNKS {
                        return Err(input(
                            path,
                            format!(
                                "сцена /{scene}: нужен RVTF v2, уменьшите число экземпляров, ресурсов или объём карт и растительности: {error}"
                            ),
                        ));
                    }
                    plan.legacy = true;
                }
            }
        }
        Ok(())
    }

    pub fn digest(&self, path: &str) -> Option<[u8; 32]> {
        self.plans
            .get(&VirtualPath::parse(path).ok()?)
            .map(|p| p.digest)
    }

    pub fn source<'a>(
        &'a self,
        handle: &'a ResourceHandle,
        snapshot: &'a Snapshot,
    ) -> impl TerrainSource + 'a {
        WindowSource {
            plans: self,
            handle,
            snapshot,
        }
    }

    pub fn prepare(
        &mut self,
        sources: &AssetSources<'_>,
        snapshot: &mut Snapshot,
        usages: &mut BTreeMap<VirtualPath, AssetUsage>,
        mut trace: Option<&mut super::BuildTrace>,
        graphical: bool,
        writable: bool,
    ) -> Result<(), BuildError> {
        let root = sources.assets_dir;
        let project = root.parent().expect("Assets is a project subdirectory");
        snapshot.check_journals(root)?;
        for (path, plan) in &mut self.plans {
            let legacy = TerrainDesc::far_path(path).map_err(|e| input(path, e))?;
            let explicit = usages.contains_key(&legacy);
            if explicit && plan.coverage.description().chunks.len() > MAX_FAR_CHUNKS {
                return Err(input(
                    path,
                    format!(
                        "удалите явную ссылку /{legacy}: для тирейна свыше {MAX_FAR_CHUNKS} чанков нужен RVTF v2"
                    ),
                ));
            }
            let v1 = explicit || (graphical && plan.legacy);
            let mut stage = |derived: VirtualPath,
                             bytes: Option<&[u8]>,
                             snapshot: &mut Snapshot|
             -> Result<(), BuildError> {
                if self.files.contains_key(&derived) {
                    return Err(input(
                        path,
                        format!("повторный производный путь /{derived}"),
                    ));
                }
                for (owner, archive) in &plan.owners {
                    super::note_dependency(
                        trace.as_deref_mut(),
                        owner,
                        path,
                        &derived,
                        "дальние данные тирейна",
                    );
                    super::record_usage(
                        usages,
                        &derived,
                        owner,
                        archive.as_deref(),
                        trace.as_deref_mut(),
                    );
                }
                let file = if let Some(bytes) = bytes {
                    let temp = match &self.temp {
                        Some(dir) => dir,
                        None => self.temp.insert(TempDir::create(project, "rve-build-far")?),
                    };
                    let file = temp.path().join(format!("{}.rvetfar", self.files.len()));
                    fs::write(&file, bytes).map_err(|e| {
                        BuildError::operational(format!(
                            "не удалось записать {}: {e}",
                            file.display()
                        ))
                    })?;
                    snapshot.record(&derived, Revision::of(bytes))?;
                    Some(file)
                } else {
                    None
                };
                if !v1 {
                    snapshot.regions.insert(derived.clone());
                }
                self.files.insert(derived, file);
                Ok(())
            };
            let desc = plan.coverage.description();
            let mut heights = BTreeMap::new();
            let mut reader = ChunkReader {
                handle: sources.handle,
                path,
                heights: &mut heights,
                snapshot,
                streamed: graphical || plan.server_streamed,
                graphical,
            };
            if v1 {
                let mut builder = TerrainFarBuilder::new(desc);
                for &coord in &desc.chunks {
                    let (chunk, len) = reader.read(coord, desc)?;
                    builder
                        .add(&chunk, len)
                        .map_err(|e| chunk_error(path, Some(coord), e))?;
                }
                if graphical {
                    for &coord in &desc.chunks {
                        let (range, base) = builder
                            .legacy_height_bounds(coord)
                            .map_err(|e| chunk_error(path, Some(coord), e))?;
                        validate_bounds(path, desc, coord, range, Some(base))?;
                    }
                }
                let far = builder.finish().map_err(|e| chunk_error(path, None, e))?;
                let bytes = writable
                    .then(|| far.encode())
                    .transpose()
                    .map_err(|e| input(path, e))?;
                stage(legacy, bytes.as_deref(), reader.snapshot)?;
            } else {
                for (region, _) in plan.coverage.regions() {
                    let bytes = reader.region(&plan.coverage, region, graphical && writable)?;
                    if graphical {
                        let derived = TerrainDesc::far_region_path(path, region)
                            .map_err(|e| input(path, e))?;
                        stage(derived, bytes.as_deref(), reader.snapshot)?;
                    }
                }
            }
            // Hash globally in ChunkCoord order, independent of region and halo order.
            plan.digest = engine_nav_scene::terrain_hash(
                desc.cell_size,
                desc.height_step,
                heights.into_iter(),
            );
        }
        // A declared region cannot sneak editor bytes into a legacy/empty resource.
        for path in usages
            .keys()
            .filter(|p| extension_is(p.as_str(), "rvetfar"))
        {
            if let Some((stem, _)) = path.as_str().rsplit_once(".chunks/far/")
                && let Ok(legacy) = VirtualPath::parse(&format!("{stem}.chunks/far.rvetfar"))
                && let Some(owner) = self.stems.get(&legacy)
                && !self.files.contains_key(path)
            {
                return Err(input(owner, format!("конфликт производного пути /{path}")));
            }
        }
        snapshot.check_journals(root)
    }
}

fn foliage(
    desc: &TerrainDesc,
    parts: &BTreeMap<VirtualPath, usize>,
) -> Result<Option<(usize, bool)>, BuildError> {
    if !desc
        .foliage_types
        .iter()
        .any(|ty| ty.kind.is_some() && ty.density > 0.)
    {
        return Ok(None);
    }
    let mut extra = 0;
    let mut billboards = false;
    for ty in &desc.foliage_types {
        if ty.kind != Some(TerrainFoliageKind::Mesh) {
            continue;
        }
        let Some(name) = &ty.model else {
            continue;
        };
        let path = VirtualPath::parse(name).map_err(|e| BuildError::input(e.to_string()))?;
        let count = parts.get(&path).copied().unwrap_or(0);
        extra += count;
        if ty.has_billboards() {
            // A tree may also need shadow geometry for each part.
            extra += count + 1;
            billboards = true;
        }
    }
    Ok(Some((extra, billboards)))
}

fn validate_bounds(
    path: &VirtualPath,
    desc: &TerrainDesc,
    c: ChunkCoord,
    range: [i32; 2],
    base: Option<i32>,
) -> Result<(), BuildError> {
    let file = chunk_path(path, c)?;
    validate_terrain_chunk_bounds([c.x, c.z], desc.height_step as f32, range, base)
        .map_err(|e| input(path, format!("/{file}: {e}")))
}

struct ChunkReader<'a> {
    handle: &'a ResourceHandle,
    path: &'a VirtualPath,
    heights: &'a mut BTreeMap<ChunkCoord, [u8; 32]>,
    snapshot: &'a mut Snapshot,
    streamed: bool,
    graphical: bool,
}

impl ChunkReader<'_> {
    fn read(
        &mut self,
        coord: ChunkCoord,
        desc: &TerrainDesc,
    ) -> Result<(TerrainChunk, u64), BuildError> {
        let path = chunk_path(self.path, coord)?;
        let bytes = read_file(
            self.handle,
            &path,
            self.streamed.then_some(MAX_STREAMED_CHUNK_BYTES),
        )?;
        self.snapshot.record(&path, Revision::of(&bytes))?;
        let chunk = decode(&path, coord, &bytes)?;
        if let std::collections::btree_map::Entry::Vacant(entry) = self.heights.entry(coord) {
            if self.graphical {
                let hi = i64::from(chunk.base())
                    + i64::from(*chunk.height_offsets().iter().max().unwrap());
                validate_bounds(self.path, desc, coord, [chunk.base(), hi as i32], None)?;
            }
            entry.insert(chunk.heights_hash());
        }
        Ok((chunk, bytes.len() as u64))
    }

    fn region(
        &mut self,
        coverage: &TerrainCoverage<'_>,
        region: engine_terrain::FarRegionCoord,
        encode: bool,
    ) -> Result<Option<Vec<u8>>, BuildError> {
        // TerrainCoverage reports structural errors. Preserve the original I/O
        // error across its callback instead of turning it into a missing chunk.
        let mut failure = None;
        let mut last = None;
        let read = |coord| {
            last = Some(coord);
            self.read(coord, coverage.description()).map_err(|error| {
                failure = Some(error);
                TerrainError::ChunkMissing(coord)
            })
        };
        let result = if encode {
            coverage.build_region(region, read).map(Some)
        } else {
            coverage.validate_region(region, read).map(|()| None)
        };
        result.map_err(|error| failure.unwrap_or_else(|| chunk_error(self.path, last, error)))
    }
}

fn read_file(
    handle: &ResourceHandle,
    path: &VirtualPath,
    limit: Option<u64>,
) -> Result<Vec<u8>, BuildError> {
    let name = format!("/{path}");
    let failed = |e| resource_error(&format!("чанк тирейна {name}"), e);
    let read = if let Some(limit) = limit {
        let size = handle
            .stat(&name)
            .and_then(|r| r.wait())
            .map_err(failed)?
            .size;
        if size > limit {
            return Err(BuildError::input(format!(
                "чанк тирейна {name}: размер {size} байт превышает предел {limit} байт"
            )));
        }
        // A replacement between stat and open must not grow the allocation.
        handle.read_range(&name, 0..size)
    } else {
        handle.read_all(&name)
    };
    read.and_then(|request| request.wait()).map_err(failed)
}

fn decode(path: &VirtualPath, coord: ChunkCoord, bytes: &[u8]) -> Result<TerrainChunk, BuildError> {
    TerrainChunk::decode(bytes, coord)
        .map_err(|e| BuildError::input(format!("чанк тирейна /{path}: {e}")))
}

struct WindowSource<'a> {
    plans: &'a Terrains,
    handle: &'a ResourceHandle,
    snapshot: &'a Snapshot,
}

impl TerrainSource for WindowSource<'_> {
    fn description(&self, path: &str) -> Option<&TerrainDesc> {
        Some(
            self.plans
                .plans
                .get(&VirtualPath::parse(path).ok()?)?
                .coverage
                .description(),
        )
    }

    fn read(&self, path: &str, coord: ChunkCoord) -> Result<TerrainChunk, TerrainReadError> {
        let read = || {
            let manifest =
                VirtualPath::parse(path).map_err(|e| BuildError::input(e.to_string()))?;
            let file = chunk_path(&manifest, coord)?;
            let expected = self.snapshot.revision(&file)?;
            let bytes = read_file(self.handle, &file, Some(expected.len))?;
            expected.check(&file, Revision::of(&bytes))?;
            decode(&file, coord, &bytes)
        };
        read().map_err(|e| {
            if e.exit_code() == 1 {
                TerrainReadError::Io(e.to_string())
            } else {
                TerrainReadError::Input(e.to_string())
            }
        })
    }
}
#[cfg(test)]
mod tests;
