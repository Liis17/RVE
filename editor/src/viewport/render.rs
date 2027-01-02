//! Подготовка кадра сцены: GPU-кэш ресурсов и команды отрисовки.

mod compatibility;
mod streamed;

pub(crate) struct TerrainViews<'a> {
    pub instances: &'a [TerrainInstance],
    pub cameras: &'a [WorldCamera],
    pub priorities: &'a std::collections::BTreeMap<u64, Vec<ChunkCoord>>,
}
pub mod thumbnail;
use crate::asset_watch::AssetChanges;
use crate::console::ConsoleLog;
use crate::materials::MaterialLibrary;
use crate::project::{OpenProject, read_resource_text};
use crate::scene_edit::EditorScene;
use crate::state::{MaterialPreviewPrimitive, SceneMaterialDrag};
use crate::terrain_edit::{EditorTerrain, EditorTerrains, LEGACY_GPU_SLOTS, TerrainRegistryId};
use crate::viewport::animation::{
    AnimationPreview, EditorAnimation, PreviewStatus, project_preview_bridge,
};
use crate::viewport::billboards::{BillboardCache, Loaded};
use crate::viewport::image_loader::{DecodedImage, ImageKind, ImageLoader};
use crate::viewport::model_loader::ModelLoader;
use crate::viewport::placement::{PlacementCache, PlacementPreview};
use engine_animation::{AnimationBridge, PaletteRemap};
use engine_assets::{Assets, Model, ModelSkeleton, decode_png};
use engine_files::VirtualPath;
use engine_render::AlphaMode;
use engine_render::{
    AntiAliasing as RenderAntiAliasing, DebugView, DirectionalLight, DrawCommand, EnvironmentId,
    EnvironmentSource, Exposure, FogVolume, Frame, FrameCamera, FrameEnvironment, LocalLight,
    LocalLightShadow, LocalLightShadowMatrices, Material, MaterialId, MeshId, NormalMipChain,
    ParticleEmitterFrame, ParticleEmitterId, ParticleMeshFrame, ParticleMeshPart, PostProcess,
    ProbeDraw, ProceduralSky, ReflectionProbe, RenderError, Renderer, SHADOW_MAP_RESOLUTION,
    ShaderId, SkinBinding, SkinId, SurfaceLighting, SurfaceShaderSource, TerrainChunkData,
    TerrainFrame, TerrainId, TextureColorSpace, TextureId, TextureRole,
    Tonemapper as RenderTonemapper, TreeSurface, Vertex, ViewSettings, ViewportId,
};
use engine_render::{
    ColorLutId, SCREEN_SHADER_PARAM_COUNT, ScreenShaderId, ScreenShaderPass, ScreenShaderStage,
    ScreenShaders,
};
use engine_resources::ResourceHandle;
use engine_scene::camera::Camera;
use engine_scene::document::{LodGroup, MaterialOverride, MeshRenderer};
use engine_scene::light::{
    cascade_view_projections, point_shadow_view_projections, spot_shadow_view_projection,
};
use engine_scene::world::ObjectHandle;
use engine_scene::world::ParticleCommand;
use engine_scene::{
    AntiAliasing, CameraSettings, EnvironmentState, LightState, LocalLightState, LodSelector,
    LodSphere, MaterialAlphaMode, MaterialAsset, MeshInstance, ParticleEmitterComponent,
    ResolvedMaterialAsset, SceneFrame, ShaderAsset, ShaderColorSpace, ShaderPropertyKind,
    TerrainInstance, Tonemapper, ViewEye, ViewOrigin, World, WorldCamera, WorldObject, WorldPoint,
};
use engine_scene::{CubeLut, PostProcessSettings};
use engine_scene::{ScreenShaderRef, ScreenShaderStage as ScreenShaderStageDoc};
use engine_scene_render::billboard::{BILLBOARD_SIZE, Billboard};
use engine_scene_render::projector_video::video_key;
use engine_scene_render::ribbon::{RibbonBuilder, RibbonGeometry, RibbonMaterials};
use engine_scene_render::{
    ParticleCommandQueue, PlacedModel, ProjectorImages, TerrainChunkBuffers, TerrainImage,
    TerrainLayerImages, TerrainLayerMaps, create_model_mesh, create_scene_part, model_alpha_mode,
    model_tree_surface, particle_emitter_desc, terrain_chunk_data, terrain_layer_maps,
    terrain_publish_group, terrain_publish_regions, terrain_render_desc,
};
use engine_terrain::{ChunkCoord, Terrain};
use glam::{Mat3, Mat4, Vec3};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::Hash;
use std::sync::Arc;
use std::time::{Duration, Instant};

const GRID_HALF_CELLS: f32 = 2000.0;
const GRID_FADE_END: f32 = 100.0;

pub(super) struct GpuModel {
    lod_thresholds: Vec<f32>,
    pub(super) bounds: Option<([f32; 3], [f32; 3])>,
    pub(super) meshes: Vec<(MeshId, Material, MaterialId)>,
    textures: Vec<TextureId>,
    /// Части без весов рисуются статически даже при наличии скелета.
    skinned_parts: engine_scene_render::character::ModelParts,
    /// Число костей скелета; палитра моста должна иметь такую же длину.
    joint_count: u32,
    /// Скелет модели: по нему палитра уровня 0 переводится на модель уровня LOD.
    skeleton: Option<ModelSkeleton>,
}

/// Ключ GPU-текстуры редактора: путь, цветовое пространство и роль.
type EditorTextureKey = (String, TextureColorSpace, TextureRole);
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ObjectMaterialKey {
    object: ObjectHandle,
    model: String,
    level: usize,
    part: usize,
    preview: bool,
}
type ObjectMaterialCache = HashMap<ObjectMaterialKey, (Material, MaterialId)>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AssetMaterialKey {
    material_revision: u64,
    shader_generation: u64,
    texture_revisions: Vec<(String, TextureColorSpace, TextureRole, u64)>,
}

struct GpuAssetMaterial {
    key: AssetMaterialKey,
    material: Material,
    id: MaterialId,
}

#[derive(Clone)]
struct GpuSurfaceShader {
    revision: u64,
    asset: ShaderAsset,
    id: ShaderId,
}

type TerrainKey = (TerrainRegistryId, u64);
struct TerrainUpload<Id> {
    patch: bool,
    revision: u64,
    resource: Option<(Id, u32)>,
    remaining: BTreeSet<ChunkCoord>,
    total: usize,
    started: Instant,
    max_batch: Duration,
}
struct TerrainResources<Id> {
    reader: Option<compatibility::Reader>,
    visible: HashMap<TerrainKey, GpuTerrain<Id>>,
    uploads: HashMap<TerrainKey, TerrainUpload<Id>>,
    retired: HashMap<TerrainKey, Vec<(Id, u32)>>,
    external_capacity: HashMap<TerrainKey, u32>,
    exact_capacity: bool,
    suspended: Option<TerrainKey>,
}
impl<Id> Default for TerrainResources<Id> {
    fn default() -> Self {
        Self {
            reader: None,
            visible: HashMap::new(),
            uploads: HashMap::new(),
            retired: HashMap::new(),
            external_capacity: HashMap::new(),
            exact_capacity: false,
            suspended: None,
        }
    }
}
impl<Id> TerrainResources<Id> {
    fn compression_target(&self, key: TerrainKey, entry: &EditorTerrain) -> Option<Id>
    where
        Id: Copy,
    {
        let gpu = self.get(&key)?;
        (self.suspended != Some(key)
            && entry.render_error().is_none()
            && !entry.manifest_render_dirty()
            && !self.uploads.contains_key(&key))
        .then_some(gpu.id)
    }

    fn needs_redraw(&self) -> bool {
        !self.uploads.is_empty() || self.retired.values().any(|retired| !retired.is_empty())
    }
    fn awaits_creation(&self) -> bool {
        self.uploads
            .values()
            .any(|upload| !upload.patch && upload.resource.is_none())
    }
    /// Uploaded chunks, total chunks, and whether creation waits for GPU retirement.
    fn upload_progress(&self, key: TerrainKey) -> Option<(usize, usize, bool)> {
        self.uploads.get(&key).map(|u| {
            (
                u.total - u.remaining.len(),
                u.total,
                !u.patch && u.resource.is_none(),
            )
        })
    }
}
impl<Id> std::ops::Deref for TerrainResources<Id> {
    type Target = HashMap<TerrainKey, GpuTerrain<Id>>;
    fn deref(&self) -> &Self::Target {
        &self.visible
    }
}
impl<Id> std::ops::DerefMut for TerrainResources<Id> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.visible
    }
}

#[derive(Clone, Copy)]
enum PlacementBudget {
    Hierarchy(usize),
    Ordinary(Option<usize>),
}
impl PlacementBudget {
    fn limit(self) -> Option<usize> {
        match self {
            Self::Hierarchy(n) => Some(n),
            Self::Ordinary(limit) => limit,
        }
    }
    fn streamed(self) -> bool {
        matches!(self, Self::Hierarchy(_))
    }

    fn fit_ordinary(
        &mut self,
        requested: usize,
        reserved: usize,
        grow: impl FnOnce() -> Result<(), RenderError>,
    ) -> Result<(), RenderError> {
        let Self::Ordinary(limit) = self else {
            return Ok(());
        };
        if requested > reserved
            && let Err(error) = grow()
        {
            // Do not suppress device loss. A continuing capacity shortage
            // needs just one console message while the old instances draw.
            if limit.replace(reserved) != Some(reserved) || error.is_device_lost() {
                return Err(error);
            }
            return Ok(());
        }
        *limit = None;
        Ok(())
    }
}

struct GpuTerrain<Id> {
    id: Id,
    /// Keep the previous window within its reserved pair count while a new
    /// placement waits for a replacement resource or additional buffers.
    placements: PlacementBudget,
    chunks: BTreeSet<ChunkCoord>,
    revision: u64,
    capacity: u32,
    target_revision: u64,
    pending: BTreeSet<ChunkCoord>,
    last_publication: Option<Duration>,
}

trait TerrainResourcePublisher {
    type Id: Copy;

    /// `None` while resources are prepared in the background; the caller asks again.
    fn create(
        &mut self,
        entry: &EditorTerrain,
        capacity: u32,
        log: &mut ConsoleLog,
    ) -> Result<Option<Self::Id>, RenderError>;
    fn publish(
        &mut self,
        id: Self::Id,
        removed: &[[i32; 2]],
        chunks: &[TerrainChunkBuffers],
    ) -> Result<(), RenderError>;
    fn free_slots(&mut self, id: Self::Id) -> Result<usize, RenderError>;
    fn destroy(&mut self, id: Self::Id) -> Result<(), RenderError>;
    fn allocated(&self, id: Self::Id) -> bool;
}

fn terrain_capacity(chunk_count: usize) -> u32 {
    chunk_count
        .saturating_mul(2)
        .saturating_add(18)
        .max(chunk_count.saturating_add(48))
        .min(LEGACY_GPU_SLOTS) as u32
}

#[derive(Default)]
struct FoliageGpuResources {
    dependencies: std::collections::HashSet<String>,
    models: Vec<GpuModel>,
    meshes: Vec<MeshId>,
    textures: Vec<TextureId>,
    materials: Vec<MaterialId>,
    /// Keeps the baked pictures for the next creation of the terrain.
    billboards: Vec<Arc<Billboard>>,
}
impl FoliageGpuResources {
    fn destroy(self, renderer: &mut Renderer) -> Result<(), RenderError> {
        for model in self.models {
            destroy_model(renderer, model)?;
        }
        for mesh in self.meshes {
            renderer.destroy_mesh(mesh)?;
        }
        for material in self.materials {
            renderer.destroy_material(material)?;
        }
        for texture in self.textures {
            renderer.destroy_texture(texture)?;
        }
        Ok(())
    }
}
enum TerrainUsage<'a> {
    Views(&'a streamed::Routes),
    Generator(&'a EditorScene),
    Release,
}

impl TerrainUsage<'_> {
    fn pairs(&self, entry: &EditorTerrain) -> Result<(usize, bool), RenderError> {
        match self {
            Self::Views(routes) => routes
                .placements
                .get(&entry.slot())
                .and_then(|n| n.checked_mul(2))
                .map(|pairs| (pairs, false))
                .ok_or_else(|| {
                    RenderError::InvalidTerrain("invalid terrain placement count".into())
                }),
            Self::Generator(scene) => {
                let count = scene
                    .view()
                    .objects
                    .iter()
                    .filter_map(|o| o.terrain.as_ref())
                    .filter(|t| t.terrain.as_str() == entry.path())
                    .count();
                Ok((count.max(1), true))
            }
            Self::Release => Err(RenderError::InvalidState(
                "terrain creation during retirement",
            )),
        }
    }
}

struct RendererTerrainPublisher<'a> {
    usage: TerrainUsage<'a>,
    cell_multiplier: u32,
    renderer: &'a mut Renderer,
    project: &'a OpenProject,
    foliage: &'a mut HashMap<TerrainId, FoliageGpuResources>,
    billboards: &'a mut BillboardCache,
}

impl RendererTerrainPublisher<'_> {
    fn allocate(
        &mut self,
        entry: &EditorTerrain,
        capacity: u32,
        log: &mut ConsoleLog,
        streaming: Option<(engine_render::TerrainHierarchyBudget, &mut Vec<[f32; 3]>)>,
    ) -> Result<Option<TerrainId>, RenderError> {
        let desc = entry.desc();
        if !self.billboards.ready(
            &self.project.assets,
            &self.project.resource_handle(),
            &desc.foliage_types,
        ) {
            return Ok(None);
        }
        let maps = load_terrain_maps(
            &self.project.assets,
            entry,
            self.renderer.max_texture_size(),
        )
        .map_err(RenderError::InvalidTerrain)?;
        for warning in &maps.warnings {
            log.warn(format!("{}: {warning}", entry.path()));
        }
        let mut layer_descs = Vec::with_capacity(desc.layers.len());
        let mut render_desc = terrain_render_desc(desc, &maps, capacity, &mut layer_descs)
            .map_err(RenderError::InvalidTerrain)?;
        render_desc.cell_size *= f64::from(self.cell_multiplier);
        render_desc.lod_base_distance *= self.cell_multiplier as f32;
        if !render_desc.foliage_types.is_empty() {
            self.renderer.preflight_editor_terrain_images(
                &render_desc,
                streaming.is_some() || matches!(self.usage, TerrainUsage::Generator(_)),
            )?;
        }
        let mut resources = FoliageGpuResources::default();
        // A layer PNG reload also replaces the GPU terrain backing the compression preview.
        resources
            .dependencies
            .extend(crate::terrain_compression::sources(desc).map(str::to_owned));
        let result = (|| {
            for (source, target) in desc
                .foliage_types
                .iter()
                .zip(&mut render_desc.foliage_types)
            {
                let Some(assets) = prepare_foliage_type(
                    self.project,
                    self.billboards,
                    entry.path(),
                    source,
                    log,
                    &mut resources.dependencies,
                ) else {
                    target.kind = None;
                    continue;
                };
                match source.kind {
                    Some(engine_terrain::TerrainFoliageKind::Card) => {
                        let path = VirtualPath::parse(source.texture.as_ref().unwrap()).unwrap();
                        let image = &assets.textures[path.as_str()];
                        let texture = self.renderer.create_texture_with_color_space(
                            image.width,
                            image.height,
                            &image.rgba,
                            TextureColorSpace::Srgb,
                        )?;
                        resources.textures.push(texture);
                        target.texture = Some(texture);
                    }
                    Some(engine_terrain::TerrainFoliageKind::Mesh) => {
                        let path = VirtualPath::parse(source.model.as_ref().unwrap()).unwrap();
                        let model = &assets.models[path.as_str()];
                        let gpu = upload_model(self.renderer, model, &HashMap::new())?;
                        target.local_bounds = model.bounds().map(|(min, max)| [min, max]).unwrap();
                        target.mesh_parts = gpu
                            .meshes
                            .iter()
                            .map(|(mesh, _, material)| (Some(*mesh), Some(*material)))
                            .collect();
                        resources.models.push(gpu);
                        let schema = engine_scene::ShaderSchema::lit();
                        for (index, path) in source
                            .materials
                            .iter()
                            .take(target.mesh_parts.len())
                            .enumerate()
                        {
                            let path = VirtualPath::parse(path).unwrap();
                            let resolved = assets.material_assets[path.as_str()]
                                .as_ref()
                                .unwrap()
                                .resolve(&schema);
                            let mut material = resolved_asset_material(&resolved, None);
                            material.tree = resources.models.last().unwrap().meshes[index].1.tree;
                            for property in &schema.properties {
                                if property.property.kind != ShaderPropertyKind::Texture {
                                    continue;
                                }
                                if let Some((path, space)) = &resolved.textures[property.slot] {
                                    let image = &assets.textures[path.as_str()];
                                    let space = match space {
                                        ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                                        _ => TextureColorSpace::Linear,
                                    };
                                    let texture = self.renderer.create_texture_with_color_space(
                                        image.width,
                                        image.height,
                                        &image.rgba,
                                        space,
                                    )?;
                                    resources.textures.push(texture);
                                    set_lit_texture(
                                        &mut material,
                                        &property.property.name,
                                        Some(texture),
                                    );
                                }
                            }
                            let id = self.renderer.create_material(&material)?;
                            resources.materials.push(id);
                            target.mesh_parts[index].1 = Some(id);
                        }
                        if let Some(billboard) = self.billboards.get(source) {
                            let albedo = self.renderer.create_color_texture_from_mips(
                                BILLBOARD_SIZE,
                                BILLBOARD_SIZE,
                                &billboard.albedo,
                            )?;
                            resources.textures.push(albedo);
                            let normals = self
                                .renderer
                                .create_texture_from_mip_chain(&billboard.normals)?;
                            resources.textures.push(normals);
                            let material = self
                                .renderer
                                .create_material(&billboard.material(albedo, normals))?;
                            resources.materials.push(material);
                            let mesh = create_model_mesh(self.renderer, &billboard.mesh)?;
                            resources.meshes.push(mesh);
                            target.billboard = Some((mesh, material));
                            for (shadow, (_, material)) in
                                billboard.shadows.iter().zip(&target.mesh_parts)
                            {
                                let mesh = create_model_mesh(self.renderer, shadow)?;
                                resources.meshes.push(mesh);
                                target.shadow_parts.push((mesh, material.unwrap()));
                            }
                            resources.billboards.push(billboard);
                        }
                    }
                    None => {}
                }
            }
            if let Some((budget, means)) = streaming {
                *means = engine_scene_render::terrain_material_means(&maps)
                    .map_err(RenderError::InvalidTerrain)?;
                let h = engine_terrain::FarHierarchy::begin_snapshot(
                    &entry.pages().unwrap().coverage,
                    means,
                )
                .map_err(|e| RenderError::InvalidTerrain(e.to_string()))?;
                self.renderer.create_editor_terrain_hierarchy(
                    &render_desc,
                    engine_scene_render::terrain_hierarchy_config(&h, budget),
                )
            } else {
                let (pairs, preview) = self.usage.pairs(entry)?;
                self.renderer
                    .create_editor_terrain(&render_desc, pairs, preview)
            }
        })();
        match result {
            Ok(id) => {
                self.foliage.insert(id, resources);
                Ok(Some(id))
            }
            Err(error) => {
                resources.destroy(self.renderer)?;
                Err(error)
            }
        }
    }
}
impl TerrainResourcePublisher for RendererTerrainPublisher<'_> {
    type Id = TerrainId;

    fn create(
        &mut self,
        entry: &EditorTerrain,
        capacity: u32,
        log: &mut ConsoleLog,
    ) -> Result<Option<TerrainId>, RenderError> {
        self.allocate(entry, capacity, log, None)
    }

    fn publish(
        &mut self,
        id: TerrainId,
        removed: &[[i32; 2]],
        chunks: &[TerrainChunkBuffers],
    ) -> Result<(), RenderError> {
        let inputs = terrain_chunk_inputs(chunks);
        if removed.is_empty() {
            self.renderer.set_terrain_chunks(id, &inputs)
        } else {
            self.renderer.remove_terrain_chunks(id, removed, &inputs)
        }
    }

    fn free_slots(&mut self, id: TerrainId) -> Result<usize, RenderError> {
        self.renderer.terrain_free_chunk_slots(id)
    }

    fn allocated(&self, id: TerrainId) -> bool {
        self.renderer.terrain_resource_allocated(id)
    }

    fn destroy(&mut self, id: TerrainId) -> Result<(), RenderError> {
        self.renderer.destroy_terrain(id)?;
        if let Some(resources) = self.foliage.remove(&id) {
            resources.destroy(self.renderer)?;
        }
        Ok(())
    }
}

pub(super) fn prepare_foliage_type(
    project: &OpenProject,
    billboards: &BillboardCache,
    terrain_path: &str,
    source: &engine_terrain::TerrainFoliageType,
    log: &mut ConsoleLog,
    dependencies: &mut std::collections::HashSet<String>,
) -> Option<Arc<engine_scene_render::foliage::FoliageAssets>> {
    let loaded: Loaded = if let Some((loaded, files)) = billboards.assets(source) {
        dependencies.extend(files.iter().cloned());
        loaded
    } else {
        prepare_foliage_assets(
            &project.assets,
            &project.resource_handle(),
            source,
            dependencies,
        )
        .map(Arc::new)
    };
    loaded
        .inspect_err(|error| {
            log.warn(format!(
                "{terrain_path}: foliage type {} ({}): {error}; skipped",
                source.id, source.name
            ));
        })
        .ok()
}

pub(super) fn prepare_foliage_assets(
    project_assets: &Assets,
    project_resources: &ResourceHandle,
    source: &engine_terrain::TerrainFoliageType,
    dependencies: &mut std::collections::HashSet<String>,
) -> Result<engine_scene_render::foliage::FoliageAssets, String> {
    let mut assets = engine_scene_render::foliage::FoliageAssets::default();
    let dependencies = std::cell::RefCell::new(dependencies);
    engine_scene_render::foliage::prepare_type(
        source,
        &mut assets,
        &mut |path| {
            dependencies.borrow_mut().insert(path.to_owned());
            read_resource_text(project_resources, path)
        },
        &mut |path| {
            dependencies.borrow_mut().insert(path.to_owned());
            // Recorded before loading: a missing file must bring the model back when it appears.
            if crate::assets_fs::is_tree(path) || crate::assets_fs::is_gltf(path) {
                let textures = project_assets.model_source_dependencies(path);
                dependencies
                    .borrow_mut()
                    .extend(textures.unwrap_or_default());
            }
            project_assets.load_model(path).map_err(|e| e.to_string())
        },
        &mut |path| {
            dependencies.borrow_mut().insert(path.to_owned());
            project_assets.load_texture(path).map_err(|e| e.to_string())
        },
    )?;
    Ok(assets)
}

fn load_terrain_maps(
    assets: &Assets,
    entry: &EditorTerrain,
    max_texture_size: u32,
) -> Result<TerrainLayerMaps, String> {
    let desc = entry.desc();
    let paths = crate::terrain_compression::sources(desc).collect::<BTreeSet<_>>();
    let mut size = [0; 2];
    for &path in &paths {
        let [w, h] =
            crate::terrain_compression::dimensions(assets, path, entry.created_file(path))?;
        size = [size[0].max(w), size[1].max(h)];
    }
    if size.into_iter().max().unwrap() > max_texture_size {
        return Err(format!(
            "terrain layer size {size:?} exceeds GPU limit {max_texture_size}"
        ));
    }
    engine_assets::lit::terrain_map_bytes(size, desc.layers.len(), [false; 3])?;

    let mut images = HashMap::new();
    for path in paths {
        let t = if let Some(bytes) = entry.created_file(path) {
            decode_png(bytes).map_err(|e| format!("{path}: {e}"))?
        } else {
            assets.load_texture(path).map_err(|e| e.to_string())?
        };
        if t.width > size[0] || t.height > size[1] {
            return Err(format!("terrain texture {path} changed during loading"));
        }
        images.insert(path, t);
    }
    let image = |path: &str| {
        let t = &images[path];
        TerrainImage {
            size: [t.width, t.height],
            rgba: &t.rgba,
        }
    };
    let layers = desc
        .layers
        .iter()
        .map(|layer| TerrainLayerImages {
            albedo: image(&layer.albedo),
            normal: layer.normal.as_deref().map(image),
            height: layer.height.as_deref().map(image),
        })
        .collect::<Vec<_>>();
    terrain_layer_maps(&layers)
}

fn terrain_chunk_buffers(
    terrain: &Terrain,
    coords: impl IntoIterator<Item = ChunkCoord>,
) -> Result<Vec<TerrainChunkBuffers>, String> {
    coords
        .into_iter()
        .map(|coord| terrain_chunk_data(terrain, coord))
        .collect()
}

fn terrain_chunk_inputs(chunks: &[TerrainChunkBuffers]) -> Vec<([i32; 2], TerrainChunkData<'_>)> {
    chunks
        .iter()
        .map(|chunk| (chunk.coord, chunk.render_data()))
        .collect()
}

fn publish_terrain<P: TerrainResourcePublisher>(
    publisher: &mut P,
    entry: &EditorTerrain,
    previous: Option<&GpuTerrain<P::Id>>,
    log: &mut ConsoleLog,
    recreate: &mut bool,
) -> Result<crate::terrain_edit::TerrainPublication<GpuTerrain<P::Id>>, RenderError> {
    use crate::terrain_edit::TerrainPublication;
    let terrain = entry
        .small()
        .ok_or_else(|| RenderError::InvalidTerrain("paged terrain requires a hierarchy".into()))?;
    let chunks = terrain
        .desc()
        .chunks
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    if chunks.len() > LEGACY_GPU_SLOTS {
        return Err(RenderError::InvalidTerrain(format!(
            "terrain exceeds {LEGACY_GPU_SLOTS} chunks"
        )));
    }
    let revision = entry.revision();

    if let Some(old) = previous.filter(|old| {
        !entry.manifest_render_dirty()
            && (old.chunks.len() >= chunks.len()
                || old.capacity as usize >= chunks.len().saturating_add(16).min(1024))
    }) {
        let removed = old
            .chunks
            .difference(&chunks)
            .map(|coord| [coord.x, coord.z])
            .collect::<Vec<_>>();
        let changed = entry.changed_chunks().iter().copied().collect::<Vec<_>>();
        let mut group = old.pending.clone();
        if old.target_revision != revision {
            let changes = entry.brush_changes();
            let topology = changed
                .iter()
                .copied()
                .filter(|coord| {
                    !changes.heights.contains_key(coord)
                        && !changes.weights.contains_key(coord)
                        && !changes.foliage.contains_key(coord)
                })
                .collect::<Vec<_>>();
            group.extend(terrain_publish_group(terrain, &topology));
            let heights = changes.heights.iter().map(|(coord, rect)| {
                let x = i64::from(coord.x) * 256;
                let z = i64::from(coord.z) * 256;
                engine_terrain::GridRect::new(
                    x + rect.min_x,
                    z + rect.min_z,
                    x + rect.max_x,
                    z + rect.max_z,
                )
            });
            group.extend(terrain_publish_regions(
                terrain,
                heights,
                changes
                    .weights
                    .keys()
                    .chain(changes.foliage.keys())
                    .copied(),
            ));
        }
        if old.target_revision != revision {
            group.extend(terrain_publish_group(
                terrain,
                &old.chunks
                    .symmetric_difference(&chunks)
                    .copied()
                    .collect::<Vec<_>>(),
            ));
        }
        group.retain(|coord| chunks.contains(coord));
        let batch_limit = terrain_batch_limit(old.capacity, chunks.len());
        if !group.is_empty() && batch_limit == 0 {
            return Err(RenderError::InvalidTerrain(
                "Terrain has no GPU chunk capacity for incremental publication; reduce its chunk count".into(),
            ));
        }
        let batch = group.iter().copied().take(batch_limit).collect::<Vec<_>>();
        if publisher.free_slots(old.id)? < batch.len() {
            return Ok(TerrainPublication::Deferred);
        }
        let mut published_chunks = old.chunks.clone();
        published_chunks.retain(|coord| chunks.contains(coord));
        for coord in &batch {
            group.remove(coord);
            published_chunks.insert(*coord);
        }
        let buffers = terrain_chunk_buffers(terrain, batch).map_err(RenderError::InvalidTerrain)?;
        if (!removed.is_empty() || !buffers.is_empty())
            && let Err(error) = publisher.publish(old.id, &removed, &buffers)
        {
            log.warn(format!("{}: {error}", entry.path()));
            *recreate = true;
        } else {
            let complete = group.is_empty();
            return Ok(TerrainPublication::Published {
                resource: GpuTerrain {
                    id: old.id,
                    placements: old.placements,
                    chunks: published_chunks,
                    revision: if complete { revision } else { old.revision },
                    capacity: old.capacity,
                    target_revision: revision,
                    pending: group,
                    last_publication: old.last_publication,
                },
                complete,
            });
        }
    }

    *recreate = true;
    Ok(TerrainPublication::Deferred)
}

fn terrain_batch_limit(capacity: u32, live: usize) -> usize {
    (capacity as usize).saturating_sub(live).min(16)
}

// All retired capacities stay charged until the publisher confirms actual release.
fn retire_terrain<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    key: TerrainKey,
    id: P::Id,
    capacity: u32,
) -> Result<(), RenderError> {
    publisher.destroy(id)?;
    resources
        .retired
        .entry(key)
        .or_default()
        .push((id, capacity));
    Ok(())
}
fn cancel_terrain_upload<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    key: TerrainKey,
) -> Result<(), RenderError> {
    if let Some(reader) = &mut resources.reader {
        reader.cancel(key);
    }
    if let Some(upload) = resources.uploads.remove(&key)
        && let Some((id, capacity)) = upload.resource
    {
        retire_terrain(publisher, resources, key, id, capacity)?;
    }
    Ok(())
}
/// Creates the terrain anew at the next publication; the visible one is drawn until then.
fn restart_terrain_upload<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    key: TerrainKey,
) -> Result<(), RenderError> {
    cancel_terrain_upload(publisher, resources, key)?;
    // The unknown revision is replaced by that of the terrain.
    resources.uploads.insert(
        key,
        TerrainUpload {
            patch: false,
            revision: u64::MAX,
            resource: None,
            remaining: BTreeSet::new(),
            total: 0,
            started: Instant::now(),
            max_batch: Duration::ZERO,
        },
    );
    Ok(())
}
fn prepare_preview_budget<P: TerrainResourcePublisher>(
    publisher: &mut P,
    real: &mut TerrainResources<P::Id>,
    preview: &mut TerrainResources<P::Id>,
    key: TerrainKey,
    capacity: u32,
) -> Result<bool, RenderError> {
    cancel_terrain_upload(publisher, real, key)?;
    for (key, retired) in preview.retired.drain() {
        real.retired.entry(key).or_default().extend(retired);
    }
    let retired = real.retired.entry(key).or_default();
    retired.retain(|(id, _)| publisher.allocated(*id));
    let charged: u32 = retired.iter().map(|(_, c)| *c).sum();
    let live = real.get(&key).map_or(0, |g| g.capacity);
    let picture = preview.get(&key).map_or(0, |g| g.capacity);
    if live + charged + picture + capacity > LEGACY_GPU_SLOTS as u32 && live > 0 {
        let gpu = real.remove(&key).unwrap();
        retire_terrain(publisher, real, key, gpu.id, gpu.capacity)?;
        return Ok(false);
    }
    preview.external_capacity.insert(key, live + charged);
    Ok(live + charged + picture + capacity <= LEGACY_GPU_SLOTS as u32)
}

fn terrain_upload_budget_allows(published: usize, elapsed: Duration) -> bool {
    published == 0 || (published < 16 && elapsed < Duration::from_millis(8))
}

fn advance_terrain_upload<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    key: TerrainKey,
    entry: &EditorTerrain,
    log: &mut ConsoleLog,
) -> Result<crate::terrain_edit::TerrainPublication<()>, RenderError> {
    use crate::terrain_edit::TerrainPublication;
    let reload = resources
        .uploads
        .get(&key)
        .is_some_and(|u| u.revision == u64::MAX);
    if resources
        .uploads
        .get(&key)
        .is_some_and(|u| u.revision != entry.revision())
    {
        cancel_terrain_upload(publisher, resources, key)?;
    }
    resources
        .retired
        .entry(key)
        .or_default()
        .retain(|(id, _)| publisher.allocated(*id));
    let visible = resources.visible.get(&key);
    resources.uploads.entry(key).or_insert_with(|| {
        let local = if reload {
            None
        } else {
            compatibility::patch(entry, visible)
        };
        let patch = local.is_some();
        let remaining = local.unwrap_or_else(|| entry.desc().chunks.iter().copied().collect());
        TerrainUpload {
            patch,
            revision: entry.revision(),
            resource: None,
            total: remaining.len(),
            remaining,
            started: Instant::now(),
            max_batch: Duration::ZERO,
        }
    });
    let paged = entry.pages().is_some();
    if paged
        && !resources.uploads[&key].remaining.is_empty()
        && compatibility::Reader::busy(&mut resources.reader, key)
    {
        return Ok(TerrainPublication::Deferred);
    }
    if resources.uploads[&key].patch {
        let id = resources[&key].id;
        if let Err(error) = compatibility::advance(publisher, resources, key, entry, id) {
            cancel_terrain_upload(publisher, resources, key)?;
            return Err(error);
        }
        if !resources.uploads[&key].remaining.is_empty() {
            return Ok(TerrainPublication::Deferred);
        }
        resources.uploads.remove(&key);
        let gpu = resources.get_mut(&key).unwrap();
        gpu.revision = entry.revision();
        gpu.target_revision = entry.revision();
        return Ok(TerrainPublication::Published {
            resource: (),
            complete: true,
        });
    }
    let capacity = if resources.exact_capacity {
        resources.uploads[&key].total as u32
    } else if paged {
        (resources.uploads[&key].total + 16).min(LEGACY_GPU_SLOTS) as u32
    } else {
        terrain_capacity(resources.uploads[&key].total)
    };
    let large = resources.uploads[&key].total > 16;
    if resources.uploads[&key].resource.is_none() {
        let retired: u32 = resources.retired[&key].iter().map(|(_, c)| *c).sum();
        let live = resources.get(&key).map_or(0, |g| g.capacity);
        if retired + live + capacity + resources.external_capacity.get(&key).copied().unwrap_or(0)
            > LEGACY_GPU_SLOTS as u32
        {
            if let Some(old) = resources.remove(&key) {
                retire_terrain(publisher, resources, key, old.id, old.capacity)?;
            }
            return Ok(TerrainPublication::Deferred);
        }
        let id = match publisher.create(entry, capacity, log) {
            Ok(Some(id)) => id,
            Ok(None) => return Ok(TerrainPublication::Deferred),
            Err(error) => {
                resources.uploads.remove(&key);
                return Err(error);
            }
        };
        resources.uploads.get_mut(&key).unwrap().resource = Some((id, capacity));
        // The compatibility reader owns admission across all paths. Start
        // it now, before a second path can allocate in the same frame.
        if large && !paged {
            return Ok(TerrainPublication::Deferred);
        }
    }
    let upload = &resources.uploads[&key];
    let (id, capacity) = upload.resource.unwrap();
    if paged && !upload.remaining.is_empty() {
        if let Err(error) = compatibility::advance(publisher, resources, key, entry, id) {
            cancel_terrain_upload(publisher, resources, key)?;
            return Err(error);
        }
        return Ok(TerrainPublication::Deferred);
    }
    if !upload.remaining.is_empty() {
        let frame_started = Instant::now();
        if large {
            let mut published = 0;
            loop {
                let coord = *resources.uploads[&key].remaining.iter().next().unwrap();
                let result = terrain_chunk_buffers(
                    entry.small().ok_or_else(|| {
                        RenderError::InvalidTerrain("paged terrain requires a hierarchy".into())
                    })?,
                    std::iter::once(coord),
                )
                .map_err(RenderError::InvalidTerrain)
                .and_then(|buffers| publisher.publish(id, &[], &buffers));
                if let Err(error) = result {
                    cancel_terrain_upload(publisher, resources, key)?;
                    return Err(error);
                }
                let upload = resources.uploads.get_mut(&key).unwrap();
                upload.remaining.remove(&coord);
                published += 1;
                if upload.remaining.is_empty()
                    || !terrain_upload_budget_allows(published, frame_started.elapsed())
                {
                    break;
                }
            }
        } else {
            let result = terrain_chunk_buffers(
                entry.small().ok_or_else(|| {
                    RenderError::InvalidTerrain("paged terrain requires a hierarchy".into())
                })?,
                upload.remaining.iter().copied(),
            )
            .map_err(RenderError::InvalidTerrain)
            .and_then(|buffers| publisher.publish(id, &[], &buffers));
            if let Err(error) = result {
                cancel_terrain_upload(publisher, resources, key)?;
                return Err(error);
            }
            resources.uploads.get_mut(&key).unwrap().remaining.clear();
        }
        let upload = resources.uploads.get_mut(&key).unwrap();
        upload.max_batch = upload.max_batch.max(frame_started.elapsed());
        if !resources.uploads[&key].remaining.is_empty() || large {
            return Ok(TerrainPublication::Deferred);
        }
    }
    let upload = &resources.uploads[&key];
    if large {
        log.info(format!(
            "Terrain GPU upload: {} chunks in {:.3}s, max frame CPU {:.3}ms",
            upload.total,
            upload.started.elapsed().as_secs_f64(),
            upload.max_batch.as_secs_f64() * 1000.0
        ));
    }
    resources.uploads.remove(&key);
    if let Some(old) = resources.remove(&key) {
        retire_terrain(publisher, resources, key, old.id, old.capacity)?;
    }
    resources.insert(
        key,
        GpuTerrain {
            id,
            placements: PlacementBudget::Ordinary(None),
            capacity,
            chunks: entry.desc().chunks.iter().copied().collect(),
            revision: entry.revision(),
            target_revision: entry.revision(),
            pending: BTreeSet::new(),
            last_publication: None,
        },
    );
    Ok(TerrainPublication::Published {
        resource: (),
        complete: true,
    })
}

fn sync_terrain_resources<P: TerrainResourcePublisher>(
    publisher: &mut P,
    resources: &mut TerrainResources<P::Id>,
    terrains: &mut EditorTerrains,
    routes: &streamed::Routes,
    log: &mut ConsoleLog,
    active_stroke: Option<u64>,
    frame_time: Duration,
) -> Result<(), RenderError> {
    resources.retired.retain(|_, retired| {
        retired.retain(|(id, _)| publisher.allocated(*id));
        !retired.is_empty()
    });
    let registry = terrains.registry_id;
    let stale = resources
        .keys()
        .chain(resources.uploads.keys())
        .copied()
        .filter(|&(id, slot)| {
            id != registry
                || terrains.by_slot(slot).is_none()
                || !routes.placements.contains_key(&slot)
        })
        .collect::<HashSet<_>>();
    for key in stale {
        cancel_terrain_upload(publisher, resources, key)?;
        if let Some(old) = resources.remove(&key) {
            retire_terrain(publisher, resources, key, old.id, old.capacity)?;
        }
    }
    for entry in terrains.iter_mut() {
        if routes.streaming.contains_key(&entry.slot())
            || !routes.placements.contains_key(&entry.slot())
        {
            continue;
        }
        let key = (registry, entry.slot());
        if resources.suspended == Some(key) {
            continue;
        }
        if entry.manifest_render_dirty()
            || (entry.pages().is_some() && !entry.changed_chunks().is_empty())
            || resources.get(&key).is_some_and(|g| g.placements.streamed())
            || resources.uploads.contains_key(&key)
            || !resources.contains_key(&key)
        {
            if active_stroke == Some(entry.slot()) {
                if entry.pages().is_some() {
                    cancel_terrain_upload(publisher, resources, key)?;
                }
                continue;
            }
            let result = entry.sync_render(None, |entry| {
                advance_terrain_upload(publisher, resources, key, entry, log)
            });
            if let Err(error) = result {
                if error.is_device_lost() {
                    return Err(error);
                }
                log.error(format!("{}: {error}", entry.path()));
            } else if !resources.uploads.contains_key(&key)
                && let Some(gpu) = resources.get_mut(&key)
            {
                gpu.last_publication = Some(frame_time);
            }
            continue;
        }
        if entry.pages().is_some() {
            continue;
        }
        let previous = resources.get(&key);
        if active_stroke == Some(entry.slot())
            && previous
                .and_then(|gpu| gpu.last_publication)
                .is_some_and(|last| frame_time.saturating_sub(last) < Duration::from_millis(33))
        {
            continue;
        }
        let mut recreate = false;
        let result = entry.sync_render(previous.map(|gpu| gpu.revision), |entry| {
            publish_terrain(publisher, entry, previous, log, &mut recreate)
        });
        match result {
            Ok(Some(mut gpu)) => {
                gpu.last_publication = Some(frame_time);
                resources.insert(key, gpu);
            }
            Ok(None) => {}
            Err(error) => log.error(format!("{}: {error}", entry.path())),
        }
        if recreate {
            if let Err(error) = entry.sync_render(None, |entry| {
                advance_terrain_upload(publisher, resources, key, entry, log)
            }) {
                log.error(format!("{}: {error}", entry.path()));
            } else if !resources.uploads.contains_key(&key)
                && let Some(gpu) = resources.get_mut(&key)
            {
                gpu.last_publication = Some(frame_time);
            }
        }
    }
    Ok(())
}

fn terrain_draws<'a, Id: Copy>(
    resources: &'a TerrainResources<Id>,
    terrains: &'a EditorTerrains,
    instances: &'a [TerrainInstance],
) -> impl Iterator<Item = (Id, &'a TerrainInstance)> {
    let mut used = BTreeMap::new();
    instances.iter().filter_map(move |instance| {
        let slot = terrains.slot_for_path(instance.path.as_str())?;
        let gpu = resources.get(&(terrains.registry_id, slot))?;
        admit_placement(&mut used, slot, gpu.placements.limit()).then_some((gpu.id, instance))
    })
}

fn admit_placement(used: &mut BTreeMap<u64, usize>, slot: u64, limit: Option<usize>) -> bool {
    let Some(limit) = limit else { return true };
    let count = used.entry(slot).or_default();
    *count += 1;
    *count <= limit
}

fn scene_terrain_draws<Id: Copy>(
    real: &TerrainResources<Id>,
    preview: &TerrainResources<Id>,
    terrains: &EditorTerrains,
    instances: &[TerrainInstance],
    origin: [f32; 3],
) -> Vec<(Id, WorldPoint, bool, u8)> {
    let mut used = BTreeMap::new();
    instances
        .iter()
        .filter_map(|instance| {
            let key = (
                terrains.registry_id,
                terrains.slot_for_path(instance.path.as_str())?,
            );
            let (gpu, offset) = if let Some(gpu) = preview.get(&key) {
                (gpu, origin)
            } else {
                (real.get(&key)?, [0.0; 3])
            };
            admit_placement(&mut used, key.1, gpu.placements.limit()).then_some((
                gpu.id,
                instance.position.translated(offset.map(f64::from)),
                instance.casts_shadow,
                instance.layer,
            ))
        })
        .collect()
}

pub struct MaterialPreviewDraw {
    pub draw: DrawCommand,
    pub camera: Camera,
    pub environment: FrameEnvironment,
}

/// Экземпляры скиннинга объекта с `animator`: путь модели, её меши и по экземпляру на меш.
/// Типы параметризованы, чтобы планирование синхронизации тестировалось без GPU.
struct SkinnedObject<M = MeshId, S = SkinId> {
    model: String,
    joint_count: u32,
    mesh_ids: Vec<M>,
    instances: Vec<Option<S>>,
    /// Уровни LOD: элемент `i` относится к уровню `i + 1`; `None` — модель уровня без скелета
    /// или не загружена.
    lods: Vec<Option<LodSkin<M, S>>>,
}

/// Скиннинг уровня LOD: экземпляры его частей и перевод палитры уровня 0 на скелет уровня.
/// Без перевода (кости не совпали) экземпляров нет и уровень рисуется в bind pose.
struct LodSkin<M = MeshId, S = SkinId> {
    model: String,
    mesh_ids: Vec<M>,
    instances: Vec<Option<S>>,
    remap: Option<Arc<PaletteRemap>>,
}

/// Модель, меши и перевод палитры уровня LOD для создания его экземпляров skinning.
type NewLodSkin = (String, Vec<MeshId>, Option<Arc<PaletteRemap>>);

/// Желаемые модель и меши уровня 0 и уровней LOD объекта с аниматором.
type WantedSkin<M> = (String, Vec<M>, Vec<Option<(String, Vec<M>)>>);

/// GPU-ресурсы вьюпорта. Модели и текстуры кэшируются по virtual path; ошибка загрузки
/// запоминается и пишется в консоль один раз, пока кэш не будет сброшен.
pub struct SceneRenderer {
    pub viewport: ViewportId,
    pub game_viewport: ViewportId,
    /// Экранные шейдеры камер по пути `.glsl`; `id == None` — компиляция не удалась.
    screen_shaders: HashMap<String, EditorScreenShader>,
    /// Начало отсчёта времени для экранных шейдеров (`rve.time`).
    screen_shader_started: Instant,
    /// LUT цветокоррекции по каноническому пути `.cube`; `None` — LUT не загрузилась (ошибка уже в
    /// консоли), камера рисуется без неё.
    color_luts: HashMap<String, Option<ColorLutId>>,
    pub material_preview_viewport: Option<ViewportId>,
    pub tree_preview: super::tree_preview::TreePreviewRenderer,
    models: HashMap<String, Option<GpuModel>>,
    model_dependencies: HashMap<String, Vec<VirtualPath>>,
    failed_reloads: HashSet<String>,
    /// Поколение каждой модели на момент последней загрузки или ошибки; мост превью
    /// пересобирается только при смене поколения модели аниматора.
    model_versions: HashMap<String, u64>,
    textures: HashMap<EditorTextureKey, Option<TextureId>>,
    terrains: TerrainResources<TerrainId>,
    streamed: streamed::Streams,
    terrain_preview: TerrainResources<TerrainId>,
    preview_entry: Option<EditorTerrain>,
    preview_chunks: Option<Arc<Vec<engine_terrain::TerrainChunk>>>,
    preview_origin: [f32; 3],
    preview_visible_origin: [f32; 3],
    foliage_resources: HashMap<TerrainId, FoliageGpuResources>,
    billboards: BillboardCache,
    texture_revisions: HashMap<EditorTextureKey, u64>,
    next_texture_revision: u64,
    asset_materials: HashMap<String, GpuAssetMaterial>,
    surface_shaders: HashMap<String, GpuSurfaceShader>,
    retired_surface_shaders: Vec<ShaderId>,
    failed_surface_shaders: HashSet<(String, u64)>,
    failed_asset_materials: HashSet<(String, AssetMaterialKey)>,
    error_material: Option<MaterialId>,
    preview_default_material: Option<MaterialId>,
    preview_asset_material: Option<(String, MaterialId)>,
    preview_shader_material: Option<(String, AssetMaterialKey, Material, MaterialId)>,
    preview_environment: Option<EnvironmentId>,
    preview_meshes: HashMap<MaterialPreviewPrimitive, MeshId>,
    reported_material_errors: HashSet<String>,
    reported_material_warnings: HashSet<String>,
    environment_sources: HashMap<String, Option<Arc<EnvironmentSource>>>,
    /// Фоновое декодирование PNG и HDR и корень проекта, для которого оно запущено.
    images: ImageLoader,
    images_root: Option<std::path::PathBuf>,
    pub projector_videos: super::projector_videos::ProjectorVideos,
    /// Цветовые пространства, в которых ждут декодирования PNG по пути.
    texture_wants: HashMap<String, HashSet<(TextureColorSpace, TextureRole)>>,
    current_environment: Option<(EditorEnvironmentKey, EnvironmentId)>,
    failed_environment: Option<EditorEnvironmentKey>,
    object_materials: ObjectMaterialCache,
    placement: PlacementCache,
    placement_materials: ObjectMaterialCache,
    grid: Option<MeshId>,
    grid_material: Option<MaterialId>,
    grid_shader: Option<ShaderId>,
    /// Декали видов в порядке [`Panel`]: матрицы принадлежат своему виду.
    decals: [Vec<engine_render::Decal>; 3],
    probe_draws: Option<Vec<ProbeDraw>>,
    scene_draws: Vec<DrawCommand>,
    scene_masks: HashSet<(ObjectHandle, usize)>,
    pub(crate) leaves: [engine_scene_render::leaves::LeafFall; 3],
    game_draws: Vec<DrawCommand>,
    /// Viewport захвата с отдельной камерой; создаётся только на время `capture_view`.
    capture_viewport: Option<ViewportId>,
    /// Список захвата: тот же мир, что и панели, но отсечение и LOD по камере захвата.
    capture_draws: Vec<DrawCommand>,
    /// Истории видов в порядке [`Panel`].
    motion: [MotionHistory; 3],
    /// Скиннинг аниматоров сцены по объектам.
    skins: HashMap<ObjectHandle, SkinnedObject>,
    /// Палитры уровней LOD кадра; в `joint_palette_refs` идут после палитр моста.
    lod_palettes: Vec<Vec<[[f32; 4]; 4]>>,
    /// История выбора LOD панелей Scene, Game и камеры захвата для гистерезиса.
    scene_lod: LodSelector,
    scene_drag_active: bool,
    scene_drag_resets_history: bool,
    game_lod: LodSelector,
    capture_lod: LodSelector,
    /// Мост редактора для превью и отпечаток его аниматоров.
    animation: EditorAnimation,
    /// Счётчик загрузок моделей и сбросов кэша; по нему заново читаются файлы клипов.
    model_generation: u64,
    /// Объекты, для которых уже выведено предупреждение о несовпадении палитры и меша.
    skin_mismatch_reported: HashSet<ObjectHandle>,
    particle_emitters: HashMap<ObjectHandle, EditorParticleEmitter>,
    particle_frames: Vec<ParticleEmitterFrame>,
    /// Объекты и материалы частиц-мешей, о пропуске которых уже сообщено.
    reported_particle_parts: HashSet<(ObjectHandle, MaterialId)>,
    particle_step: f32,
    ribbon_builder: RibbonBuilder,
    /// Ленты и следы кадра: Scene, Game и захват рисуют одну геометрию.
    ribbons: RibbonGeometry,
    particle_clock: Option<Instant>,
    particles_playing: Option<bool>,
    playing: bool,
}

/// Вид редактора, который рисует сцену. Списки отрисовки и история движения у каждого свои.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Panel {
    Scene,
    Game,
    Capture,
}

/// Сцена кадра в координатах одного вида: точка отсчёта лежит рядом с его глазом.
pub(crate) struct ViewScene {
    pub camera: Camera,
    pub frame: SceneFrame,
    local_lights: Vec<LocalLight>,
    local_light_shadows: Vec<LocalLightShadow>,
    pub fog_volumes: Vec<FogVolume>,
}

impl ViewScene {
    /// `frame` — кадр [`World::build_frame`] в мировых координатах.
    pub fn new(
        frame: &SceneFrame,
        camera: WorldCamera,
        fog_quality: engine_scene::FogQuality,
    ) -> Self {
        let (origin, camera) = camera.view();
        let frame = frame.clone().into_view(origin);
        let fog_volumes = frame
            .fog_volumes
            .iter()
            .filter_map(|instance| engine_scene_render::fog_volume(instance, fog_quality))
            .collect();
        Self {
            camera,
            frame,
            local_lights: Vec::new(),
            local_light_shadows: Vec::new(),
            fog_volumes,
        }
    }

    /// Готовит локальные источники вида. Вызывается после загрузки текстур кадра: повторная
    /// загрузка PNG уничтожает прежнюю текстуру.
    pub fn light(&mut self, images: &ProjectorImages) {
        // Пока картинка декодируется, источник не светит; об ошибке сообщает загрузка текстуры.
        engine_scene_render::drop_dark_projectors(&mut self.frame, images);
        (self.local_lights, self.local_light_shadows) =
            render_local_lights(&self.frame.local_lights, images);
    }

    pub fn origin(&self) -> ViewOrigin {
        self.frame.origin
    }

    fn eye(&self) -> ViewEye {
        ViewEye {
            origin: self.origin(),
            position: self.camera.position,
        }
    }
}

/// История матриц одного вида. Продвигается только вместе с его отправленным кадром, поэтому
/// скрытая панель не влияет на остальные и сама начинает историю заново.
#[derive(Default)]
struct MotionHistory {
    origin: Option<ViewOrigin>,
    previous_models: HashMap<ObjectHandle, PlacedModel>,
    current_models: HashMap<ObjectHandle, PlacedModel>,
    /// Камера вида, если её выбирает пользователь, и режим Play.
    source: Option<(Option<ObjectHandle>, bool)>,
    reset_pending: bool,
}

impl MotionHistory {
    fn begin_frame(&mut self, camera: Option<ObjectHandle>, playing: bool) {
        let source = (camera, playing);
        if self.source.is_some_and(|previous| previous != source) {
            self.reset();
        }
        self.source = Some(source);
        self.current_models.clear();
    }

    /// Задаёт точку отсчёта кадра. Переход в другой сектор историю сохраняет, смена точного и
    /// абсолютного режима сбрасывает. Возвращает `true`, если вид только что стал абсолютным.
    fn enter_view(&mut self, origin: ViewOrigin) -> bool {
        let absolute = origin == ViewOrigin::Absolute;
        let was_absolute = self
            .origin
            .replace(origin)
            .map(|previous| previous == ViewOrigin::Absolute);
        if was_absolute.is_some_and(|previous| previous != absolute) {
            self.reset();
        }
        absolute && was_absolute != Some(true)
    }

    fn reset(&mut self) {
        self.previous_models.clear();
        self.reset_pending = true;
    }

    fn previous_model(&self, object: ObjectHandle) -> Option<[[f32; 4]; 4]> {
        self.previous_models
            .get(&object)?
            .in_view(self.origin.unwrap_or_default())
    }

    fn record_current(&mut self, object: ObjectHandle, model: PlacedModel) {
        self.current_models.insert(object, model);
    }

    fn commit_frame(&mut self) {
        self.previous_models = std::mem::take(&mut self.current_models);
        self.reset_pending = false;
    }

    /// Итог кадра: `drawn` — вид был в кадре, `submitted` — кадр ушёл на GPU.
    fn finish_frame(&mut self, drawn: bool, submitted: bool) {
        if !drawn {
            self.current_models.clear();
            self.reset();
        } else if submitted {
            self.commit_frame();
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EditorEnvironmentKey {
    Hdr(String),
    Procedural {
        colors_and_sun: [u32; 11],
        sun_direction: [i32; 3],
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EnvironmentCreation {
    Success,
    MissingSource,
    ResourceError,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EnvironmentTransition {
    Keep,
    Replace,
    DropToDefault,
}

fn environment_transition(
    current: Option<&EditorEnvironmentKey>,
    requested: &EditorEnvironmentKey,
    creation: EnvironmentCreation,
) -> EnvironmentTransition {
    match creation {
        EnvironmentCreation::Success => EnvironmentTransition::Replace,
        EnvironmentCreation::MissingSource | EnvironmentCreation::ResourceError
            if current == Some(requested) =>
        {
            EnvironmentTransition::Keep
        }
        EnvironmentCreation::MissingSource | EnvironmentCreation::ResourceError => {
            EnvironmentTransition::DropToDefault
        }
    }
}

/// GPU-эмиттер редактора: id в renderer и компонент, по которому он создан.
struct EditorParticleEmitter {
    id: ParticleEmitterId,
    component: ParticleEmitterComponent,
    texture: Option<String>,
    texture_id: Option<TextureId>,
}

/// Создаёт значение через `create` и вставляет его в `entries` вместо прежнего. Возвращает прежнее значение,
/// которое вызывающий уничтожает уже после успешного создания; при ошибке `entries` не меняется.
fn replace_entry<K: Eq + Hash, V, E>(
    entries: &mut HashMap<K, V>,
    key: K,
    create: impl FnOnce() -> Result<V, E>,
) -> Result<Option<V>, E> {
    let value = create()?;
    Ok(entries.insert(key, value))
}

impl SceneRenderer {
    pub(crate) fn check_terrain_capture(scene: &EditorScene) -> Result<(), String> {
        streamed::check_capture(scene)
    }
    pub(crate) fn terrain_views_pending(&self) -> bool {
        self.streamed.pending()
            || self.streamed.capture_error.is_some()
            || !self.terrains.uploads.is_empty()
    }
    pub(crate) fn take_terrain_capture_error(&mut self) -> Option<String> {
        self.streamed.capture_error.take()
    }
    /// Uploaded chunks, total chunks, and whether creation waits for GPU retirement.
    pub fn terrain_upload_progress(
        &self,
        terrains: &EditorTerrains,
        slot: u64,
    ) -> Option<(usize, usize, bool)> {
        let key = (terrains.registry_id, slot);
        self.streamed
            .progress(key)
            .or_else(|| self.terrains.upload_progress(key))
    }

    pub fn new(renderer: &mut Renderer) -> Result<Self, RenderError> {
        Ok(Self {
            viewport: renderer.create_viewport(1, 1)?,
            game_viewport: renderer.create_viewport(1, 1)?,
            material_preview_viewport: None,
            tree_preview: Default::default(),
            models: HashMap::new(),
            model_dependencies: HashMap::new(),
            failed_reloads: HashSet::new(),
            model_versions: HashMap::new(),
            textures: HashMap::new(),
            terrains: TerrainResources::default(),
            streamed: streamed::Streams::default(),
            terrain_preview: TerrainResources {
                exact_capacity: true,
                ..Default::default()
            },
            preview_entry: None,
            preview_chunks: None,
            preview_origin: [0.0; 3],
            preview_visible_origin: [0.0; 3],
            foliage_resources: HashMap::new(),
            billboards: BillboardCache::default(),
            images: ImageLoader::default(),
            images_root: None,
            projector_videos: Default::default(),
            texture_wants: HashMap::new(),
            texture_revisions: HashMap::new(),
            next_texture_revision: 0,
            asset_materials: HashMap::new(),
            surface_shaders: HashMap::new(),
            retired_surface_shaders: Vec::new(),
            failed_surface_shaders: HashSet::new(),
            failed_asset_materials: HashSet::new(),
            error_material: None,
            preview_default_material: None,
            preview_asset_material: None,
            preview_shader_material: None,
            preview_environment: None,
            preview_meshes: HashMap::new(),
            reported_material_errors: HashSet::new(),
            reported_material_warnings: HashSet::new(),
            particle_emitters: HashMap::new(),
            particle_frames: Vec::new(),
            reported_particle_parts: HashSet::new(),
            particle_step: 0.0,
            ribbon_builder: RibbonBuilder::default(),
            ribbons: RibbonGeometry::default(),
            particle_clock: None,
            particles_playing: None,
            screen_shaders: HashMap::new(),
            screen_shader_started: Instant::now(),
            color_luts: HashMap::new(),
            playing: false,
            environment_sources: HashMap::new(),
            current_environment: None,
            failed_environment: None,
            object_materials: HashMap::new(),
            placement: PlacementCache::default(),
            placement_materials: HashMap::new(),
            grid: None,
            grid_material: None,
            grid_shader: None,
            decals: Default::default(),
            scene_draws: Vec::new(),
            scene_masks: HashSet::new(),
            leaves: Default::default(),
            game_draws: Vec::new(),
            capture_viewport: None,
            capture_draws: Vec::new(),
            motion: Default::default(),
            probe_draws: None,
            skins: HashMap::new(),
            lod_palettes: Vec::new(),
            scene_lod: LodSelector::default(),
            scene_drag_active: false,
            scene_drag_resets_history: false,
            game_lod: LodSelector::default(),
            capture_lod: LodSelector::default(),
            animation: EditorAnimation::default(),
            model_generation: 0,
            skin_mismatch_reported: HashSet::new(),
        })
    }

    /// Drops in-flight decodes from paths retired by an internal Project relocation.
    pub fn restart_asset_readers(&mut self, project: &OpenProject) {
        self.images.restart(project.assets.clone());
        self.images_root = Some(project.root.clone());
        self.texture_wants.clear();
    }

    /// Удаляет кэшированные ресурсы: файлы на диске могли измениться.
    pub fn clear_cache(
        &mut self,
        renderer: &mut Renderer,
        cpu_models: &mut HashMap<String, Arc<Model>>,
    ) -> Result<(), RenderError> {
        if let Some((_, environment)) = self.current_environment.take() {
            renderer.destroy_environment(environment)?;
        }
        if let Some(environment) = self.preview_environment.take() {
            renderer.destroy_environment(environment)?;
        }
        self.environment_sources.clear();
        self.projector_videos.clear(renderer);
        self.images_root = None;
        self.texture_wants.clear();
        self.model_dependencies.clear();
        self.failed_reloads.clear();
        self.failed_environment = None;
        self.model_generation += 1;
        self.model_versions.clear();
        self.skin_mismatch_reported.clear();
        self.release_skins(renderer)?;
        self.placement = PlacementCache::default();
        for (_, (_, material)) in self.placement_materials.drain() {
            renderer.destroy_material(material)?;
        }
        for model in self.models.drain().filter_map(|(_, model)| model) {
            destroy_model(renderer, model)?;
        }
        for (_, (_, material)) in self.object_materials.drain() {
            renderer.destroy_material(material)?;
        }
        for (_, material) in self.asset_materials.drain() {
            renderer.destroy_material(material.id)?;
        }
        self.ribbons = RibbonGeometry::default();
        self.preview_asset_material = None;
        if let Some((_, _, _, material)) = self.preview_shader_material.take() {
            renderer.destroy_material(material)?;
        }
        if let Some(material) = self.preview_default_material.take() {
            renderer.destroy_material(material)?;
        }
        if let Some(material) = self.error_material.take() {
            renderer.destroy_material(material)?;
        }
        for (_, shader) in self.surface_shaders.drain() {
            renderer.destroy_surface_shader(shader.id)?;
        }
        for shader in self.retired_surface_shaders.drain(..) {
            renderer.destroy_surface_shader(shader)?;
        }
        for texture in self.textures.drain().filter_map(|(_, texture)| texture) {
            renderer.destroy_texture(texture)?;
        }
        self.streamed.clear(renderer)?;
        self.terrains.reader.take();
        for upload in self.terrains.uploads.drain().map(|(_, upload)| upload) {
            if let Some((id, _)) = upload.resource {
                renderer.destroy_terrain(id)?;
            }
        }
        for upload in self.terrain_preview.uploads.drain().map(|(_, u)| u) {
            if let Some((id, _)) = upload.resource {
                renderer.destroy_terrain(id)?;
            }
        }
        for (_, gpu) in self.terrain_preview.drain() {
            renderer.destroy_terrain(gpu.id)?;
        }
        self.terrain_preview.retired.clear();
        self.preview_entry = None;
        self.preview_chunks = None;
        self.terrains.retired.clear();
        for terrain in self.terrains.drain().map(|(_, terrain)| terrain) {
            renderer.destroy_terrain(terrain.id)?;
        }
        for shader in self
            .screen_shaders
            .drain()
            .filter_map(|(_, entry)| entry.id)
        {
            renderer.destroy_screen_shader(shader)?;
        }
        for lut in self.color_luts.drain().filter_map(|(_, lut)| lut) {
            renderer.destroy_color_lut(lut)?;
        }
        for mesh in self.preview_meshes.drain().map(|(_, mesh)| mesh) {
            renderer.destroy_mesh(mesh)?;
        }
        for (_, resources) in self.foliage_resources.drain() {
            resources.destroy(renderer)?;
        }
        self.billboards.clear();
        self.texture_revisions.clear();
        self.reported_material_errors.clear();
        self.reported_material_warnings.clear();
        self.failed_surface_shaders.clear();
        self.failed_asset_materials.clear();
        cpu_models.clear();
        Ok(())
    }

    /// Загружает ресурсы объектов мира, которых ещё нет в кэше. Модели разбираются в фоне:
    /// до готовности объект не рисуется, а готовые модели загружаются в GPU в этом вызове.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn sync_assets(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        world: &World,
        cpu_models: &mut HashMap<String, Arc<Model>>,
        loader: &mut ModelLoader,
        log: &mut ConsoleLog,
        placement_preview: Option<&PlacementPreview>,
    ) -> Result<(), RenderError> {
        self.placement.sync(project, placement_preview);
        let placement = self
            .placement
            .active
            .as_ref()
            .map(|(_, geometry)| std::rc::Rc::clone(geometry));
        let mut active_environments = HashSet::new();
        self.accept_images(renderer, project, log)?;
        let finished = loader.finished();
        for (path, loaded) in finished {
            // Успех и ошибка меняют состояние модели: мост аниматоров, который её использует,
            // должен это увидеть (загрузка или предупреждение). Остальные мосты не затрагиваются.
            self.model_generation += 1;
            self.model_versions
                .insert(path.clone(), self.model_generation);
            let previous = self.models.remove(&path).flatten();
            let had_previous = previous.is_some();
            match loaded {
                Ok(loaded) => {
                    if let Some(warning) = loaded.dependency_warning {
                        log.push(
                            crate::console::LogLevel::Warn,
                            format!("{path}: не удалось прочитать зависимости модели: {warning}"),
                        );
                    }
                    let normal_chains = loaded.normal_chains;
                    let model = Arc::new(loaded.model);
                    let gpu = match upload_model(renderer, &model, &normal_chains) {
                        Ok(gpu) => gpu,
                        Err(error) if is_resource_error(&error) => {
                            self.models.insert(path.clone(), previous);
                            self.failed_reloads.insert(path.clone());
                            let message = if had_previous {
                                format!("{path}: {error}; сохранена прежняя версия модели")
                            } else {
                                format!("{path}: {error}")
                            };
                            log.error(message);
                            continue;
                        }
                        Err(error) => {
                            self.models.insert(path, previous);
                            return Err(error);
                        }
                    };
                    let (current, old, _) = cache_update(previous, Ok(gpu));
                    self.models.insert(path.clone(), current);
                    self.model_dependencies
                        .insert(path.clone(), loaded.dependencies);
                    self.failed_reloads.remove(&path);
                    if let Some(old) = old {
                        // Новая модель префаба не сбрасывает историю скиннинга других объектов.
                        let replaced: Vec<_> = self
                            .skins
                            .iter()
                            .filter_map(|(&object, skin)| {
                                (skin.model == path
                                    || skin.lods.iter().flatten().any(|lod| lod.model == path))
                                .then_some(object)
                            })
                            .collect();
                        for object in replaced {
                            if let Some(skin) = self.skins.remove(&object) {
                                release_skin(renderer, skin)?;
                            }
                        }
                        destroy_model(renderer, old)?;
                    }
                    cpu_models.insert(path, model);
                }
                Err(error) => {
                    let (current, _, error) = cache_update(previous, Err(error));
                    self.models.insert(path.clone(), current);
                    self.failed_reloads.insert(path.clone());
                    if let Some(error) = error {
                        if had_previous {
                            log.error(format!("{path}: {error}; сохранена прежняя версия модели"));
                        } else {
                            log.error(format!("{path}: {error}"));
                        }
                    }
                }
            }
        }
        for path in color_texture_paths(world) {
            self.sync_texture(
                renderer,
                project,
                log,
                path.as_str(),
                TextureColorSpace::Srgb,
                TextureRole::Color,
            )?;
        }
        for object in world.objects() {
            if let Some(path) = object
                .environment
                .as_ref()
                .and_then(|environment| environment.hdr.as_ref())
            {
                let path = path.as_str();
                active_environments.insert(path.to_owned());
                if !self.environment_sources.contains_key(path)
                    && !self.images.request(ImageKind::Hdr, path)
                {
                    log.error(format!("{path}: фоновая загрузка недоступна"));
                    self.environment_sources.insert(path.to_owned(), None);
                }
            }
        }
        // Ghost uses the same GPU loader as scene objects, but only its visible meshes request
        // resources. Prefab environments, particles and other non-mesh components stay inert.
        let preview_objects = placement.iter().flat_map(|ghost| {
            ghost
                .frame
                .meshes
                .iter()
                .filter_map(|mesh| ghost.world.object(mesh.object))
        });
        for object in world.objects().iter().chain(preview_objects) {
            let Some(mesh) = &object.mesh_renderer else {
                continue;
            };
            let levels = object
                .lod_group
                .as_ref()
                .map_or(1, |group| group.levels.len() + 1);
            for level in 0..levels {
                let Some(model_path) = lod_model_path(mesh, object.lod_group.as_ref(), level)
                else {
                    continue;
                };
                if !self.models.contains_key(model_path) {
                    match cpu_models.get(model_path).cloned() {
                        // Цепочки normal map освобождены после первой загрузки: путь без них
                        // строит их при создании текстуры.
                        Some(model) => match upload_model(renderer, &model, &HashMap::new()) {
                            Ok(gpu) => {
                                self.models.insert(model_path.to_owned(), Some(gpu));
                                self.failed_reloads.remove(model_path);
                            }
                            Err(error) if is_resource_error(&error) => {
                                self.models.insert(model_path.to_owned(), None);
                                self.failed_reloads.insert(model_path.to_owned());
                                log.error(format!("{model_path}: {error}"));
                            }
                            Err(error) => return Err(error),
                        },
                        None => {
                            if !loader.request(model_path) {
                                log.error(format!("{model_path}: фоновая загрузка недоступна"));
                                self.models.insert(model_path.to_owned(), None);
                            }
                        }
                    }
                }
            }
            for level in 0..levels {
                if let Some(path) = lod_texture_path(mesh, object.lod_group.as_ref(), level) {
                    self.sync_texture(
                        renderer,
                        project,
                        log,
                        path,
                        TextureColorSpace::Srgb,
                        TextureRole::Color,
                    )?;
                }
            }
            if let Some(override_material) = &mesh.material {
                for (path, color_space, role) in [
                    override_material
                        .metallic_roughness_texture
                        .as_ref()
                        .map(|path| (path.as_str(), TextureColorSpace::Linear, TextureRole::Color)),
                    override_material.normal_texture.as_ref().map(|path| {
                        (
                            path.as_str(),
                            TextureColorSpace::Linear,
                            TextureRole::Normal,
                        )
                    }),
                    override_material
                        .emissive_texture
                        .as_ref()
                        .map(|path| (path.as_str(), TextureColorSpace::Srgb, TextureRole::Color)),
                    override_material
                        .occlusion_texture
                        .as_ref()
                        .map(|path| (path.as_str(), TextureColorSpace::Linear, TextureRole::Color)),
                ]
                .into_iter()
                .flatten()
                {
                    self.sync_texture(renderer, project, log, path, color_space, role)?;
                }
            }
        }
        self.environment_sources
            .retain(|path, _| active_environments.contains(path));
        Ok(())
    }

    pub(crate) fn placement_bounds(&self) -> Option<(String, [Vec3; 2])> {
        let (request, geometry) = self.placement.active.as_ref()?;
        let bounds = geometry.bounds(|path| self.models.get(path)?.as_ref()?.bounds)?;
        Some((request.path.clone(), bounds))
    }

    pub fn sync_terrain_preview(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        scene: &EditorScene,
        manager: &mut crate::terrain_generate::TerrainGenerateManager,
        log: &mut ConsoleLog,
    ) -> Result<(), RenderError> {
        let source = manager.preview_source();
        let preview = manager.preview();
        let mut publisher = RendererTerrainPublisher {
            usage: TerrainUsage::Generator(scene),
            cell_multiplier: preview.map_or(1, |p| p.cell_multiplier),
            renderer,
            project,
            foliage: &mut self.foliage_resources,
            billboards: &mut self.billboards,
        };
        let wanted = source.map(|(slot, _)| (scene.terrains().registry_id, slot));
        let stale: HashSet<_> = self
            .terrain_preview
            .keys()
            .chain(self.terrain_preview.uploads.keys())
            .copied()
            .filter(|key| Some(*key) != wanted || preview.is_none())
            .collect();
        for key in stale {
            cancel_terrain_upload(&mut publisher, &mut self.terrain_preview, key)?;
            if let Some(gpu) = self.terrain_preview.remove(&key) {
                retire_terrain(
                    &mut publisher,
                    &mut self.terrain_preview,
                    key,
                    gpu.id,
                    gpu.capacity,
                )?;
            }
        }
        for (key, retired) in self.terrain_preview.retired.drain() {
            self.terrains
                .retired
                .entry(key)
                .or_default()
                .extend(retired);
        }
        let (Some((slot, desc)), Some(preview)) = (source, preview) else {
            self.preview_entry = None;
            self.preview_chunks = None;
            self.terrain_preview.external_capacity.clear();
            return Ok(());
        };
        let key = (scene.terrains().registry_id, slot);
        cancel_terrain_upload(&mut publisher, &mut self.terrains, key)?;
        if self
            .preview_chunks
            .as_ref()
            .is_none_or(|chunks| !Arc::ptr_eq(chunks, &preview.chunks))
        {
            cancel_terrain_upload(&mut publisher, &mut self.terrain_preview, key)?;
            let mut desc = desc.clone();
            desc.chunks = preview.chunks.iter().map(|c| c.coord()).collect();
            let terrain = Terrain::from_parts(desc, preview.chunks.as_ref().clone())
                .map_err(|e| RenderError::InvalidTerrain(e.to_string()))?;
            let revision = self
                .preview_entry
                .as_ref()
                .map_or(1, |e| e.revision().wrapping_add(1));
            self.preview_entry = Some(
                scene
                    .terrains()
                    .by_slot(slot)
                    .unwrap()
                    .preview_entry(terrain, revision),
            );
            self.preview_origin =
                preview.offset(self.preview_entry.as_ref().unwrap().desc().cell_size);
            self.preview_chunks = Some(preview.chunks.clone());
        }
        let entry = self.preview_entry.as_ref().unwrap();
        if self
            .terrain_preview
            .get(&key)
            .is_some_and(|g| g.revision == entry.revision())
        {
            return Ok(());
        }
        let capacity = entry.desc().chunks.len() as u32;
        if !prepare_preview_budget(
            &mut publisher,
            &mut self.terrains,
            &mut self.terrain_preview,
            key,
            capacity,
        )? {
            return Ok(());
        }
        match advance_terrain_upload(&mut publisher, &mut self.terrain_preview, key, entry, log) {
            Ok(crate::terrain_edit::TerrainPublication::Published { .. }) => {
                self.preview_visible_origin = self.preview_origin
            }
            Ok(_) => {}
            Err(error) => {
                cancel_terrain_upload(&mut publisher, &mut self.terrain_preview, key)?;
                if let Some(gpu) = self.terrain_preview.remove(&key) {
                    retire_terrain(
                        &mut publisher,
                        &mut self.terrain_preview,
                        key,
                        gpu.id,
                        gpu.capacity,
                    )?;
                }
                if error.is_device_lost() {
                    return Err(error);
                }
                manager.preview_failed(error.to_string());
            }
        }
        Ok(())
    }
    pub fn sync_compression(
        &self,
        renderer: &mut Renderer,
        project: &OpenProject,
        scene: &EditorScene,
        preview: &mut crate::terrain_compression::Preview,
        playing: bool,
        frames: &mut [TerrainFrame],
    ) {
        preview.sync(
            renderer,
            project,
            scene.terrains(),
            |key| {
                if playing {
                    return None;
                }
                self.terrains
                    .compression_target(key, scene.terrains().by_slot(key.1)?)
            },
            frames,
        );
    }

    pub fn scene_terrain_frames(
        &self,
        scene: &EditorScene,
        instances: &[TerrainInstance],
    ) -> Vec<TerrainFrame> {
        scene_terrain_draws(
            &self.terrains,
            &self.terrain_preview,
            scene.terrains(),
            instances,
            self.preview_visible_origin,
        )
        .into_iter()
        .map(|(id, origin, casts_shadow, layer)| TerrainFrame {
            layer,
            compressed_preview: false,
            id,
            origin,
            casts_shadow,
        })
        .collect()
    }

    pub fn sync_terrains(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        scene: &mut EditorScene,
        views: TerrainViews<'_>,
        log: &mut ConsoleLog,
    ) -> Result<Vec<TerrainFrame>, RenderError> {
        let instances = views.instances;
        let active_stroke = scene.terrain_stroke_slot();
        let frame_time = self.screen_shader_started.elapsed();
        let routes = streamed::Routes::new(scene);
        self.terrains.external_capacity.clear();
        self.terrains.suspended = None;
        if let Some(entry) = &self.preview_entry {
            let key = (scene.terrains().registry_id, entry.slot());
            let charged = self.terrain_preview.get(&key).map_or(0, |g| g.capacity)
                + self
                    .terrain_preview
                    .uploads
                    .get(&key)
                    .and_then(|u| u.resource)
                    .map_or(0, |(_, c)| c);
            self.terrains.external_capacity.insert(key, charged);
            self.terrains.suspended = Some(key);
        }
        sync_terrain_resources(
            &mut RendererTerrainPublisher {
                usage: TerrainUsage::Views(&routes),
                cell_multiplier: 1,
                renderer,
                project,
                foliage: &mut self.foliage_resources,
                billboards: &mut self.billboards,
            },
            &mut self.terrains,
            scene.terrains_mut(),
            &routes,
            log,
            active_stroke,
            frame_time,
        )?;
        self.streamed.sync(
            &mut RendererTerrainPublisher {
                usage: TerrainUsage::Views(&routes),
                cell_multiplier: 1,
                renderer,
                project,
                foliage: &mut self.foliage_resources,
                billboards: &mut self.billboards,
            },
            &mut self.terrains,
            scene,
            &routes,
            views,
            log,
        )?;
        // Changing placements does not change a legacy terrain revision. A
        // generator preview has only the Scene view. Its source also serves
        // Game, even while the preview is being replaced.
        let registry = scene.terrains().registry_id;
        for (&slot, &count) in &routes.placements {
            let key = (registry, slot);
            for (resources, views) in [(&mut self.terrains, 2), (&mut self.terrain_preview, 1)] {
                let Some(gpu) = resources.get_mut(&key) else {
                    continue;
                };
                if gpu.placements.streamed() {
                    continue;
                }
                let id = gpu.id;
                let reserved = renderer.terrain_reserved_pairs(id)? / views;
                if let Err(error) = gpu.placements.fit_ordinary(count, reserved, || {
                    renderer.reserve_editor_terrain_views(&[(id, count)], views)
                }) {
                    if error.is_device_lost() {
                        return Err(error);
                    }
                    if let Some(entry) = scene.terrains().by_slot(slot) {
                        log.error(format!("{}: {error}", entry.path()));
                    }
                }
            }
        }
        if !self.streamed.pending()
            && !self.terrains.awaits_creation()
            && !self.terrain_preview.awaits_creation()
        {
            self.billboards.prune();
        }
        Ok(terrain_draws(&self.terrains, scene.terrains(), instances)
            .map(|(id, instance)| TerrainFrame {
                layer: instance.layer,
                compressed_preview: false,
                id,
                origin: instance.position,
                casts_shadow: instance.casts_shadow,
            })
            .collect())
    }

    /// Создаёт экранные шейдеры камеры, которых ещё нет в кэше. Ошибка записывается в `errors`
    /// и не мешает кадру: проход пропускается.
    pub fn sync_screen_shaders(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        screens: &[ScreenShaderRef],
        errors: &mut HashMap<String, String>,
    ) {
        for shader in screens {
            let path = shader.shader.as_str();
            if self.screen_shaders.contains_key(path) {
                continue;
            }
            let entry = match load_screen_shader(renderer, project, path) {
                Ok(id) => {
                    errors.remove(path);
                    EditorScreenShader { id: Some(id) }
                }
                Err(error) => {
                    errors.insert(path.to_owned(), error);
                    EditorScreenShader { id: None }
                }
            };
            self.screen_shaders.insert(path.to_owned(), entry);
        }
    }

    /// Создаёт LUT цветокоррекции постобработки, если её ещё нет в кэше. Ошибка пишется в консоль
    /// один раз и не мешает кадру: камера рисуется без LUT, пока файл не изменится.
    pub fn sync_color_lut(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        post: &PostProcessSettings,
        log: &mut ConsoleLog,
    ) {
        let Some(path) = post.color_grading.lut_path() else {
            return;
        };
        if self.color_luts.contains_key(path.as_str()) {
            return;
        }
        let lut = match load_color_lut(renderer, project, path.as_str()) {
            Ok(id) => Some(id),
            Err(error) => {
                log.error(format!("LUT цветокоррекции: {error}"));
                None
            }
        };
        self.color_luts.insert(path.as_str().to_owned(), lut);
    }

    fn color_lut(&self, post: &PostProcessSettings) -> Option<ColorLutId> {
        cached_color_lut(&self.color_luts, post)
    }

    /// Экранные шейдеры вида. Scene-вид их не применяет: искажения мешали бы редактированию.
    fn screen_shader_view(&self, screens: &[ScreenShaderRef], with_grid: bool) -> ScreenShaders {
        let mut view = ScreenShaders {
            time: self.screen_shader_started.elapsed().as_secs_f32(),
            ..ScreenShaders::default()
        };
        if with_grid {
            view.time = 0.0;
            return view;
        }
        let known = screens
            .iter()
            .filter(|shader| shader.enabled)
            .filter_map(|shader| {
                let id = self.screen_shaders.get(shader.shader.as_str())?.id?;
                Some((id, shader))
            });
        for (slot, (shader, source)) in known.take(view.passes.len()).enumerate() {
            let mut params = [0.0_f32; SCREEN_SHADER_PARAM_COUNT];
            for (value, parameter) in params.iter_mut().zip(&source.params) {
                *value = *parameter;
            }
            view.passes[slot] = Some(ScreenShaderPass {
                shader,
                stage: match source.stage {
                    ScreenShaderStageDoc::BeforePost => ScreenShaderStage::BeforePost,
                    ScreenShaderStageDoc::AfterPost => ScreenShaderStage::AfterPost,
                },
                params,
            });
        }
        view
    }

    pub fn ensure_material_preview_viewport(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<ViewportId, RenderError> {
        if let Some(viewport) = self.material_preview_viewport {
            return Ok(viewport);
        }
        let viewport = renderer.create_viewport(1, 1)?;
        self.material_preview_viewport = Some(viewport);
        Ok(viewport)
    }

    pub fn free_material_preview_viewport(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<(), RenderError> {
        if let Some(viewport) = self.material_preview_viewport.take() {
            renderer.free_viewport(viewport)?;
        }
        Ok(())
    }

    /// Перезагружает ресурсы по изменённым зависимостям, включая карты слоёв и растительность.
    pub fn reload_changed(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        changes: &AssetChanges,
        loader: &mut ModelLoader,
        log: &mut ConsoleLog,
        screen_errors: &mut HashMap<String, String>,
    ) -> Result<(), RenderError> {
        self.billboards
            .reload(|dependencies| foliage_matches_changes(dependencies, changes));
        let uploading: Vec<_> = self.terrains.uploads.keys().copied().collect();
        {
            let mut publisher = RendererTerrainPublisher {
                usage: TerrainUsage::Release,
                cell_multiplier: 1,
                renderer,
                project,
                foliage: &mut self.foliage_resources,
                billboards: &mut self.billboards,
            };
            for key in uploading {
                restart_terrain_upload(&mut publisher, &mut self.terrains, key)?;
            }
        }
        self.streamed.invalidate_candidates(|id| {
            self.foliage_resources
                .get(&id)
                .is_some_and(|r| foliage_matches_changes(&r.dependencies, changes))
        });
        let changed_terrains = self
            .terrains
            .iter()
            .filter_map(|(key, terrain)| {
                self.foliage_resources
                    .get(&terrain.id)
                    .filter(|resources| foliage_matches_changes(&resources.dependencies, changes))
                    .map(|_| *key)
            })
            .collect::<Vec<_>>();
        let mut publisher = RendererTerrainPublisher {
            usage: TerrainUsage::Release,
            cell_multiplier: 1,
            renderer,
            project,
            foliage: &mut self.foliage_resources,
            billboards: &mut self.billboards,
        };
        for key in changed_terrains {
            if self.streamed.invalidate(key) {
                continue;
            }
            restart_terrain_upload(&mut publisher, &mut self.terrains, key)?;
        }
        if changes.rescan || changes.tree_changed || changes.prefab_paths().next().is_some() {
            self.placement = PlacementCache::default();
        }
        self.projector_videos
            .reload(|path| key_matches_changes(changes, path));
        let texture_keys = changed_texture_keys(self.textures.keys(), changes);
        for (path, color_space, role) in &texture_keys {
            self.texture_wants
                .entry(path.clone())
                .or_default()
                .insert((*color_space, *role));
        }
        // Файл декодируется по разу на вид (цвет и normal map); результат применяется к ролям из
        // `texture_wants` того же вида.
        for (kind, path) in texture_reload_requests(&texture_keys) {
            self.images.reload(kind, &path);
        }

        // Изменённый `.glsl` (при rescan — все кэшированные) перекомпилируется; ошибка оставляет
        // прежнюю версию и текст для инспектора.
        let changed_shaders = self
            .screen_shaders
            .keys()
            .filter(|path| key_matches_changes(changes, path))
            .cloned()
            .collect::<Vec<_>>();
        for path in changed_shaders {
            match load_screen_shader(renderer, project, &path) {
                Ok(id) => {
                    screen_errors.remove(&path);
                    let previous = self
                        .screen_shaders
                        .insert(path, EditorScreenShader { id: Some(id) });
                    if let Some(previous) = previous.and_then(|entry| entry.id) {
                        renderer.destroy_screen_shader(previous)?;
                    }
                }
                Err(error) => {
                    log.error(format!(
                        "экранный шейдер: {error}; сохранена прежняя версия"
                    ));
                    screen_errors.insert(path, error);
                }
            }
        }

        // Изменённая `.cube` пересоздаётся; ошибка оставляет прежнюю LUT.
        let changed_luts = self
            .color_luts
            .keys()
            .filter(|path| key_matches_changes(changes, path))
            .cloned()
            .collect::<Vec<_>>();
        for path in changed_luts {
            match load_color_lut(renderer, project, &path) {
                Ok(id) => {
                    if let Some(previous) = self.color_luts.insert(path, Some(id)).flatten() {
                        renderer.destroy_color_lut(previous)?;
                    }
                }
                Err(error) => {
                    log.error(format!(
                        "LUT цветокоррекции: {error}; сохранена прежняя версия"
                    ));
                }
            }
        }

        let environment_paths = self
            .environment_sources
            .keys()
            .filter(|path| {
                changes.rescan
                    || changes
                        .hdr_paths()
                        .any(|changed| same_virtual_path(changed.as_str(), path))
                    || changes.directory_paths.iter().any(|changed| {
                        VirtualPath::parse(path).is_ok_and(|key| path_is_parent(changed, &key))
                    })
            })
            .cloned()
            .collect::<Vec<_>>();
        for path in environment_paths {
            self.images.reload(ImageKind::Hdr, &path);
        }

        let pending = loader
            .pending_paths()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let plan = model_reload_plan(
            changes,
            &self.models,
            &self.model_dependencies,
            &self.failed_reloads,
            &pending,
        );
        let unknown_dependencies_changed = changes.rescan
            || changes.model_dependency_paths().next().is_some()
            || !changes.directory_paths.is_empty();
        if unknown_dependencies_changed {
            loader.stale_pending();
        } else {
            for path in plan.pending {
                loader.reload(&path);
            }
        }
        for path in plan.cached {
            loader.reload(&path);
        }
        Ok(())
    }

    /// Применяет декодированную PNG к кэшу текстуры в цветовом пространстве `color_space`.
    /// Первая загрузка и перезагрузка идут одним путём: ошибка сохраняет прежнюю текстуру.
    fn apply_texture(
        &mut self,
        renderer: &mut Renderer,
        log: &mut ConsoleLog,
        path: String,
        color_space: TextureColorSpace,
        role: TextureRole,
        result: Result<&DecodedImage, String>,
    ) -> Result<(), RenderError> {
        let key = (path.clone(), color_space, role);
        let previous = self.textures.get(&key).copied().flatten();
        let had_previous = previous.is_some();
        match result {
            Ok(image) => {
                let replacement = match create_editor_texture(renderer, image, color_space, role) {
                    Ok(replacement) => replacement,
                    Err(error) if is_resource_error(&error) => {
                        let (current, _, error) = cache_update(previous, Err(error.to_string()));
                        self.textures.insert(key, current);
                        if let Some(error) = error {
                            let message = if had_previous {
                                format!("{path}: {error}; сохранена прежняя версия текстуры")
                            } else {
                                format!("{path}: {error}")
                            };
                            log.error(message);
                        }
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                let (current, old, _) = cache_update(previous, Ok(replacement));
                self.textures.insert(key, current);
                self.bump_texture_revision((path.clone(), color_space, role));
                if let Some(old) = old {
                    renderer.destroy_texture(old)?;
                }
            }
            Err(error) => {
                let (current, _, error) = cache_update(previous, Err(error.to_string()));
                self.textures.insert(key, current);
                if let Some(error) = error {
                    let message = if had_previous {
                        format!("{path}: {error}; сохранена прежняя версия текстуры")
                    } else {
                        format!("{path}: {error}")
                    };
                    log.error(message);
                }
            }
        }
        Ok(())
    }

    /// Применяет декодированный HDR к источникам окружения; текущее GPU-окружение этого пути
    /// пересоздаётся. Ошибка сохраняет прежний источник.
    fn apply_hdr(
        &mut self,
        renderer: &mut Renderer,
        log: &mut ConsoleLog,
        path: String,
        result: Result<engine_assets::HdrImageData, String>,
    ) -> Result<(), RenderError> {
        let previous = self.environment_sources.get(&path).cloned().flatten();
        let had_previous = previous.is_some();
        match result {
            Ok(image) => {
                let replacement = Arc::new(EnvironmentSource::Equirect {
                    width: image.width,
                    height: image.height,
                    rgb: image.rgb,
                });
                let key = EditorEnvironmentKey::Hdr(path.clone());
                let current_matches = self
                    .current_environment
                    .as_ref()
                    .is_some_and(|(current, _)| current == &key);
                let gpu_replacement = if current_matches {
                    match renderer.create_environment(&replacement) {
                        Ok(environment) => Some(environment),
                        Err(error) if is_resource_error(&error) => {
                            let transition = environment_transition(
                                self.current_environment
                                    .as_ref()
                                    .map(|(current, _)| current),
                                &key,
                                EnvironmentCreation::ResourceError,
                            );
                            let (current, _, _) = cache_update(previous, Err(error.to_string()));
                            self.environment_sources.insert(path.clone(), current);
                            if transition == EnvironmentTransition::Keep {
                                log.error(format!("{path}: {error}; сохранено прежнее окружение"));
                            } else {
                                log.error(format!("{path}: {error}"));
                                if let Some((_, previous)) = self.current_environment.take() {
                                    renderer.destroy_environment(previous)?;
                                }
                            }
                            self.failed_environment = Some(key);
                            return Ok(());
                        }
                        Err(error) => return Err(error),
                    }
                } else {
                    None
                };
                self.environment_sources
                    .insert(path.clone(), Some(replacement));
                if let Some(environment) = gpu_replacement {
                    let previous = self.current_environment.replace((key, environment));
                    self.failed_environment = None;
                    if let Some((_, previous)) = previous {
                        renderer.destroy_environment(previous)?;
                    }
                } else if self.failed_environment.as_ref() == Some(&key) {
                    self.failed_environment = None;
                }
            }
            Err(error) => {
                let (current, _, error) = cache_update(previous, Err(error.to_string()));
                self.environment_sources.insert(path.clone(), current);
                if let Some(error) = error {
                    let message = if had_previous {
                        format!("{path}: {error}; сохранена прежняя версия HDR")
                    } else {
                        format!("{path}: {error}")
                    };
                    log.error(message);
                }
            }
        }
        Ok(())
    }

    /// Принимает изображения, декодированные в фоне, и создаёт для них GPU-ресурсы.
    fn accept_images(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        log: &mut ConsoleLog,
    ) -> Result<(), RenderError> {
        self.ensure_image_loader(project);
        for (kind, path, result) in self.images.finished() {
            match kind {
                ImageKind::Texture | ImageKind::NormalTexture => {
                    let role = match kind {
                        ImageKind::NormalTexture => TextureRole::Normal,
                        _ => TextureRole::Color,
                    };
                    for (color_space, role) in
                        take_wants_for_role(&mut self.texture_wants, &path, role)
                    {
                        self.apply_texture(
                            renderer,
                            log,
                            path.clone(),
                            color_space,
                            role,
                            result.as_ref().map_err(Clone::clone),
                        )?;
                    }
                }
                ImageKind::Hdr => {
                    let image = result.map(|image| match image {
                        DecodedImage::Hdr(image) => image,
                        _ => unreachable!("запрос HDR вернул текстуру"),
                    });
                    self.apply_hdr(renderer, log, path, image)?;
                }
            }
        }
        Ok(())
    }

    /// Декодер изображений работает с ресурсами открытого проекта; смена проекта
    /// перезапускает его, и результаты прежнего проекта отбрасываются.
    fn ensure_image_loader(&mut self, project: &OpenProject) {
        if self.images_root.as_deref() != Some(project.root.as_path()) {
            self.images.restart(project.assets.clone());
            self.images_root = Some(project.root.clone());
            self.texture_wants.clear();
        }
    }

    pub fn decals(&self) -> &[engine_render::Decal] {
        &self.decals[Panel::Scene as usize]
    }

    /// Загруженные картинки проекторов сцены и размеры картинок и видео по пути без ведущего `/`.
    pub fn projector_images(
        &self,
        renderer: &Renderer,
        world: &World,
    ) -> (ProjectorImages, HashMap<String, [u32; 2]>) {
        projector_images(
            world,
            &self.textures,
            |texture| renderer.texture_size(texture),
            |video| renderer.projector_video_size(video),
        )
    }

    pub fn probe_asset_revisions(&self) -> [u64; 2] {
        [self.model_generation, self.next_texture_revision]
    }

    /// Images and staged terrain publication need another frame, including GPU retirement waits.
    pub fn images_pending(&self) -> bool {
        self.images.has_pending()
            || self.streamed.pending()
            || self.terrains.needs_redraw()
            || self.terrain_preview.needs_redraw()
    }

    /// Запрашивает текстуру, если её ещё нет в кэше. PNG декодируется в фоне: до готовности
    /// материал рисуется без неё, а готовая текстура повышает ревизию и пересобирает материалы.
    fn sync_texture(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        log: &mut ConsoleLog,
        path: &str,
        color_space: TextureColorSpace,
        role: TextureRole,
    ) -> Result<(), RenderError> {
        let key = (path.to_owned(), color_space, role);
        if self.textures.contains_key(&key) {
            return Ok(());
        }
        self.accept_images(renderer, project, log)?;
        if self.textures.contains_key(&key)
            || self
                .texture_wants
                .get(path)
                .is_some_and(|wants| wants.contains(&(color_space, role)))
        {
            return Ok(());
        }
        if self.images.request(image_kind(role), path) {
            self.texture_wants
                .entry(path.to_owned())
                .or_default()
                .insert((color_space, role));
        } else {
            log.error(format!("{path}: фоновая загрузка недоступна"));
            self.textures.insert(key, None);
        }
        Ok(())
    }

    fn bump_texture_revision(&mut self, key: EditorTextureKey) {
        self.next_texture_revision = self.next_texture_revision.wrapping_add(1).max(1);
        self.texture_revisions
            .insert(key, self.next_texture_revision);
    }

    fn ensure_error_material(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<MaterialId, RenderError> {
        if let Some(material) = self.error_material {
            return Ok(material);
        }
        let material = renderer.create_material(&Material {
            base_color: [1.0, 0.0, 1.0],
            emissive: [0.08, 0.0, 0.08],
            roughness: 1.0,
            ..Material::default()
        })?;
        self.error_material = Some(material);
        Ok(material)
    }

    fn ensure_surface_shader(
        &mut self,
        renderer: &mut Renderer,
        path: &str,
        library: &MaterialLibrary,
        log: &mut ConsoleLog,
    ) -> Result<Option<GpuSurfaceShader>, RenderError> {
        let Some(cached) = library.shader(path) else {
            self.report_material_error(log, format!("{path}: шейдер отсутствует в библиотеке"));
            return Ok(None);
        };
        if let Some(error) = &cached.error {
            self.report_material_error(log, error.clone());
        }
        let Some(asset) = cached.asset.as_ref() else {
            if let Some(error) = &cached.error {
                self.report_material_error(log, error.clone());
            }
            return Ok(None);
        };
        if let Some(shader) = self.surface_shaders.get(path)
            && shader.revision == cached.revision
        {
            return Ok(Some(shader.clone()));
        }
        if self
            .failed_surface_shaders
            .contains(&(path.to_owned(), cached.revision))
        {
            return Ok(self.surface_shaders.get(path).cloned());
        }
        let source = library
            .shader_source(path)
            .unwrap_or_else(|| crate::materials::surface_source(asset));
        match renderer.create_surface_shader(&source) {
            Ok(id) => {
                let replacement = GpuSurfaceShader {
                    revision: cached.revision,
                    asset: asset.clone(),
                    id,
                };
                if let Some(previous) = self
                    .surface_shaders
                    .insert(path.to_owned(), replacement.clone())
                {
                    self.retired_surface_shaders.push(previous.id);
                }
                Ok(Some(replacement))
            }
            Err(RenderError::InvalidShader(error)) => {
                self.failed_surface_shaders
                    .insert((path.to_owned(), cached.revision));
                let message = if self.surface_shaders.contains_key(path) {
                    format!("{path}: {error}; сохранена прежняя версия шейдера")
                } else {
                    format!("{path}: {error}")
                };
                self.report_material_error(log, message);
                Ok(self.surface_shaders.get(path).cloned())
            }
            Err(error) => Err(error),
        }
    }

    fn report_material_error(&mut self, log: &mut ConsoleLog, message: String) {
        if self.reported_material_errors.insert(message.clone()) {
            log.error(message);
        }
    }

    fn prepare_asset_materials(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        library: &MaterialLibrary,
        paths: &HashSet<String>,
        preview_shader_path: Option<&str>,
        log: &mut ConsoleLog,
    ) -> Result<HashMap<String, (Material, MaterialId)>, RenderError> {
        let error_id = self.ensure_error_material(renderer)?;
        self.reload_surface_shaders_transactionally(
            renderer,
            project,
            library,
            paths,
            preview_shader_path,
            log,
        )?;
        let mut prepared = HashMap::with_capacity(paths.len());
        for path in paths {
            let Some(cached) = library.material(path).cloned() else {
                self.report_material_error(
                    log,
                    format!("{path}: материал отсутствует в библиотеке"),
                );
                prepared.insert(path.clone(), (error_material(), error_id));
                continue;
            };
            if let Some(error) = cached.error.as_ref().filter(|_| cached.draft.is_none()) {
                self.report_material_error(log, error.clone());
                prepared.insert(path.clone(), (error_material(), error_id));
                continue;
            }
            let Some(asset) = cached.effective_asset().cloned() else {
                prepared.insert(path.clone(), (error_material(), error_id));
                continue;
            };
            let shader = if let Some(shader_path) = &asset.shader {
                self.ensure_surface_shader(renderer, shader_path.as_str(), library, log)?
            } else {
                None
            };
            if asset.shader.is_some() && shader.is_none() {
                prepared.insert(path.clone(), (error_material(), error_id));
                continue;
            }
            let (key, material) = self.resolve_asset_material(
                renderer,
                project,
                path,
                cached.revision,
                &asset,
                shader.as_ref(),
                log,
            )?;
            let current = self.asset_materials.get(path);
            let id = if current.is_some_and(|current| current.key == key) {
                current.unwrap().id
            } else if self
                .failed_asset_materials
                .contains(&(path.clone(), key.clone()))
            {
                if let Some(current) = current {
                    prepared.insert(path.clone(), (current.material, current.id));
                    continue;
                }
                prepared.insert(path.clone(), (error_material(), error_id));
                continue;
            } else {
                match renderer.create_material(&material) {
                    Ok(id) => {
                        self.failed_asset_materials
                            .retain(|(failed_path, _)| failed_path != path);
                        let previous = self
                            .asset_materials
                            .insert(path.clone(), GpuAssetMaterial { key, material, id });
                        if let Some(previous) = previous {
                            renderer.destroy_material(previous.id)?;
                        }
                        id
                    }
                    Err(error) if is_resource_error(&error) => {
                        self.failed_asset_materials
                            .insert((path.clone(), key.clone()));
                        let message = format!("{path}: {error}; используется материал ошибки");
                        self.report_material_error(log, message);
                        prepared.insert(path.clone(), (error_material(), error_id));
                        continue;
                    }
                    Err(error) => return Err(error),
                }
            };
            prepared.insert(path.clone(), (material, id));
        }
        Ok(prepared)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_asset_material(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        path: &str,
        material_revision: u64,
        asset: &MaterialAsset,
        shader: Option<&GpuSurfaceShader>,
        log: &mut ConsoleLog,
    ) -> Result<(AssetMaterialKey, Material), RenderError> {
        let schema = shader.map_or_else(engine_scene::ShaderSchema::lit, |shader| {
            shader.asset.layout()
        });
        let resolved = asset.resolve(&schema);
        let warning_key = format!("{path}:{material_revision}");
        for warning in &resolved.warnings {
            let key = format!("{warning_key}:{warning}");
            if self.reported_material_warnings.insert(key) {
                log.push(crate::console::LogLevel::Warn, format!("{path}: {warning}"));
            }
        }
        let mut texture_revisions = Vec::new();
        let mut material = resolved_asset_material(&resolved, shader.map(|shader| shader.id));
        for (slot, texture) in resolved.textures.iter().enumerate() {
            let Some((texture_path, color_space)) = texture else {
                continue;
            };
            let render_space = match color_space {
                ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                ShaderColorSpace::Linear => TextureColorSpace::Linear,
            };
            let role = slot_texture_role(&schema, slot);
            self.sync_texture(
                renderer,
                project,
                log,
                texture_path.as_str(),
                render_space,
                role,
            )?;
            let texture_id = self
                .textures
                .get(&(texture_path.as_str().to_owned(), render_space, role))
                .copied()
                .flatten();
            bind_asset_texture(&mut material, &schema, slot, texture_id);
            let revision = self
                .texture_revisions
                .get(&(texture_path.as_str().to_owned(), render_space, role))
                .copied()
                .unwrap_or(0);
            texture_revisions.push((
                texture_path.as_str().to_owned(),
                render_space,
                role,
                revision,
            ));
        }
        Ok((
            AssetMaterialKey {
                material_revision,
                shader_generation: shader.map_or(0, |shader| shader.revision),
                texture_revisions,
            },
            material,
        ))
    }

    fn reload_surface_shaders_transactionally(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        library: &MaterialLibrary,
        active_materials: &HashSet<String>,
        preview_shader_path: Option<&str>,
        log: &mut ConsoleLog,
    ) -> Result<(), RenderError> {
        let mut shader_paths = active_materials
            .iter()
            .filter_map(|path| library.material(path)?.effective_asset()?.shader.as_ref())
            .map(|path| path.as_str().to_owned())
            .collect::<HashSet<_>>();
        if let Some(path) = preview_shader_path {
            shader_paths.insert(path.to_owned());
        }

        for path in shader_paths {
            let Some(cached) = library.shader(&path) else {
                continue;
            };
            let Some(asset) = cached.asset.as_ref() else {
                continue;
            };
            if !surface_shader_rebuild_needed(
                self.surface_shaders
                    .get(&path)
                    .map(|current| current.revision),
                &self.failed_surface_shaders,
                &path,
                cached.revision,
            ) {
                continue;
            }
            let source = library
                .shader_source(&path)
                .unwrap_or_else(|| crate::materials::surface_source(asset));
            let shader_id = match renderer.create_surface_shader(&source) {
                Ok(shader) => shader,
                Err(RenderError::InvalidShader(error)) => {
                    self.failed_surface_shaders
                        .insert((path.clone(), cached.revision));
                    self.report_material_error(
                        log,
                        if self.surface_shaders.contains_key(&path) {
                            format!("{path}: {error}; сохранена прежняя версия шейдера")
                        } else {
                            format!("{path}: {error}")
                        },
                    );
                    continue;
                }
                Err(error) => return Err(error),
            };
            let candidate = GpuSurfaceShader {
                revision: cached.revision,
                asset: asset.clone(),
                id: shader_id,
            };
            let dependent_paths = materials_using_shader(
                active_materials,
                |material_path| {
                    library
                        .material(material_path)
                        .and_then(|material| material.effective_asset())
                        .and_then(|material| material.shader.as_ref())
                        .map(|shader_path| shader_path.as_str().to_owned())
                },
                &path,
            );
            let mut staged = Vec::with_capacity(dependent_paths.len());
            let mut failure = None;
            for material_path in dependent_paths {
                let Some(material) = library.material(&material_path) else {
                    continue;
                };
                if material.error.is_some() && material.draft.is_none() {
                    continue;
                }
                let Some(asset) = material.effective_asset() else {
                    continue;
                };
                let (key, resolved) = match self.resolve_asset_material(
                    renderer,
                    project,
                    &material_path,
                    material.revision,
                    asset,
                    Some(&candidate),
                    log,
                ) {
                    Ok(resolved) => resolved,
                    Err(error) => {
                        for (_, _, _, id) in staged.drain(..) {
                            renderer.destroy_material(id)?;
                        }
                        renderer.destroy_surface_shader(shader_id)?;
                        return Err(error);
                    }
                };
                match renderer.create_material(&resolved) {
                    Ok(id) => staged.push((material_path, key, resolved, id)),
                    Err(error) if is_resource_error(&error) => {
                        failure = Some((material_path, error));
                        break;
                    }
                    Err(error) => {
                        for (_, _, _, id) in staged.drain(..) {
                            renderer.destroy_material(id)?;
                        }
                        renderer.destroy_surface_shader(shader_id)?;
                        return Err(error);
                    }
                }
            }
            if let Some((failed_path, error)) = failure {
                for (_, _, _, id) in staged.drain(..) {
                    renderer.destroy_material(id)?;
                }
                renderer.destroy_surface_shader(shader_id)?;
                self.failed_surface_shaders
                    .insert((path.clone(), cached.revision));
                self.report_material_error(
                    log,
                    format!(
                        "{failed_path}: {error}; сохранена прежняя версия шейдера и материалов"
                    ),
                );
                continue;
            }

            if let Some(previous) = self.surface_shaders.insert(path.clone(), candidate) {
                self.retired_surface_shaders.push(previous.id);
            }
            self.failed_surface_shaders
                .retain(|(failed_path, _)| failed_path != &path);
            let mut retired_materials = Vec::new();
            for (material_path, key, material, id) in staged {
                if let Some(previous) = self.asset_materials.insert(
                    material_path.clone(),
                    GpuAssetMaterial { key, material, id },
                ) {
                    retired_materials.push(previous.id);
                }
                self.failed_asset_materials
                    .retain(|(failed_path, _)| failed_path != &material_path);
            }
            for material in retired_materials {
                renderer.destroy_material(material)?;
            }
        }
        Ok(())
    }

    fn retire_unused_surface_shaders(
        &mut self,
        renderer: &mut Renderer,
        preview_shader_path: Option<&str>,
    ) -> Result<(), RenderError> {
        let mut referenced = self
            .asset_materials
            .values()
            .filter_map(|material| material.material.shader)
            .collect::<HashSet<_>>();
        if let Some((_, _, material, _)) = &self.preview_shader_material
            && let Some(shader) = material.shader
        {
            referenced.insert(shader);
        }
        let unused = unused_surface_shaders(
            self.surface_shaders
                .iter()
                .map(|(path, shader)| (path.clone(), shader.id)),
            &referenced,
            preview_shader_path,
        );
        for (path, shader) in unused {
            renderer.destroy_surface_shader(shader)?;
            self.surface_shaders.remove(&path);
        }
        let mut keep = Vec::new();
        for shader in self.retired_surface_shaders.drain(..) {
            if referenced.contains(&shader) {
                keep.push(shader);
            } else {
                renderer.destroy_surface_shader(shader)?;
            }
        }
        self.retired_surface_shaders = keep;
        Ok(())
    }

    /// Возвращает offscreen-viewport захвата, создавая его при первом запросе.
    pub fn ensure_capture_viewport(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<ViewportId, RenderError> {
        if let Some(viewport) = self.capture_viewport {
            return Ok(viewport);
        }
        let viewport = renderer.create_viewport(1, 1)?;
        self.capture_viewport = Some(viewport);
        Ok(viewport)
    }

    /// Освобождает offscreen-viewport после завершения или отмены захвата.
    pub fn release_capture_viewport(&mut self, renderer: &mut Renderer) -> Result<(), RenderError> {
        self.capture_draws.clear();
        self.motion[Panel::Capture as usize] = MotionHistory::default();
        if let Some(viewport) = self.capture_viewport.take() {
            renderer.free_viewport(viewport)?;
        }
        Ok(())
    }

    /// Снимок построенного кадра Scene: по нему щелчок попадает в те же уровни LOD и части, что
    /// нарисованы. Действует после отправки кадра.
    pub(crate) fn shown_scene(
        &self,
        world: &World,
        view: &ViewScene,
        size: [u32; 2],
    ) -> ShownScene {
        let lods = world
            .objects()
            .iter()
            .filter(|object| {
                object.lod_group.is_some() || self.scene_lod.previous_level(object.handle).is_some()
            })
            .map(|object| {
                let pick = ScenePickLod {
                    sphere: lod_sphere(&self.models, object),
                    level: self.scene_lod.previous_level(object.handle),
                };
                (object.id.clone(), pick)
            })
            .collect();
        ShownScene {
            origin: view.origin(),
            camera: view.camera,
            size,
            lods,
            masks: self.scene_masks.clone(),
        }
    }

    /// Строит отдельные draw lists для Scene и Game; сетка добавляется только в Scene.
    /// Список захвата строится только при `capture_view`, без захвата работы нет. `frame` содержит
    /// мировые данные; меши для зондов собираются, когда `bake_probes` предупреждает о запекании.
    #[allow(clippy::too_many_arguments)]
    pub fn build_draws(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        materials: &MaterialLibrary,
        log: &mut ConsoleLog,
        preview_asset: Option<&str>,
        scene_material_drag: Option<&SceneMaterialDrag>,
        world: &World,
        frame: &SceneFrame,
        particle_commands: &ParticleCommandQueue,
        scene_terrain_frames: &[TerrainFrame],
        terrain_frames: &[TerrainFrame],
        scene_time: f64,
        particle_dt: Option<f32>,
        scene_view: &ViewScene,
        game_view: &ViewScene,
        capture_view: Option<&ViewScene>,
        grid: Option<(WorldPoint, f32)>,
        play_bridge: Option<&AnimationBridge>,
        bake_probes: bool,
    ) -> Result<(), RenderError> {
        let scene_drag_active = scene_material_drag.is_some() || self.placement.active.is_some();
        // Never blend transient objects/materials into Scene's next frame. Game/capture are
        // unaffected and retain their own temporal histories.
        self.scene_drag_resets_history = self.scene_drag_active || scene_drag_active;
        self.scene_drag_active = scene_drag_active;
        let mut active_asset_paths = active_material_paths(world, preview_asset);
        if let Some(drag) = scene_material_drag {
            active_asset_paths.insert(drag.path.as_str().to_owned());
        }
        if let Some((_, ghost)) = &self.placement.active {
            active_asset_paths.extend(
                ghost
                    .frame
                    .meshes
                    .iter()
                    .filter_map(|instance| {
                        ghost.world.object(instance.object)?.mesh_renderer.as_ref()
                    })
                    .flat_map(|mesh| mesh.materials.iter().flatten())
                    .map(|path| path.as_str().to_owned()),
            );
        }
        let preview_shader_path =
            preview_asset.filter(|path| path.to_ascii_lowercase().ends_with(".rveshader"));
        let asset_materials = self.prepare_asset_materials(
            renderer,
            project,
            materials,
            &active_asset_paths,
            preview_shader_path,
            log,
        )?;
        let views = [Some(scene_view), Some(game_view), capture_view];
        for ((history, view), name) in self
            .motion
            .iter_mut()
            .zip(views)
            .zip(["Scene", "Game", "capture"])
        {
            if let Some(view) = view
                && history.enter_view(view.origin())
            {
                log.warn(format!(
                    "{name}: камера за пределами точных координат, вид рисуется в f32"
                ));
            }
        }
        self.decals.iter_mut().for_each(Vec::clear);
        let mut resolved = HashMap::new();
        for instance in &frame.decals {
            let path = instance.decal.material.as_str();
            let result = resolved.entry(path).or_insert_with(|| {
                materials
                    .decal_material(path)
                    .and_then(|asset| decal_material(&asset, &self.textures))
            });
            match result {
                Ok(Some(_)) => {}
                Ok(None) => {} // Texture is still loading.
                Err(error) => {
                    let id = &world.object(instance.object).expect("live decal").id;
                    self.report_material_error(log, format!("{id}: decal {path}: {error}"));
                }
            }
        }
        for (decals, view) in self.decals.iter_mut().zip(views) {
            let Some(view) = view else { continue };
            decals.extend(view.frame.decals.iter().filter_map(|instance| {
                let material = resolved.get(instance.decal.material.as_str())?;
                let material = material.as_ref().ok()?.as_ref()?;
                Some(engine_scene_render::decal(instance, *material))
            }));
        }
        self.preview_asset_material = preview_asset
            .filter(|path| path.to_ascii_lowercase().ends_with(".rvemat"))
            .and_then(|path| {
                asset_materials
                    .get(path)
                    .map(|(_, material)| (path.to_owned(), *material))
            });
        self.scene_draws.clear();
        self.scene_masks.clear();
        self.game_draws.clear();
        self.capture_draws.clear();
        self.sync_particles(renderer, world, frame, particle_commands, particle_dt)?;
        let bridge = play_bridge.or(self.animation.bridge());
        let palette_index = palette_indices(world, &self.skins, bridge);
        self.lod_palettes.clear();
        let used_object_materials = {
            let mut resources = DrawResources {
                models: &self.models,
                textures: &self.textures,
                asset_materials: &asset_materials,
                error_material: self.error_material,
                object_materials: &mut self.object_materials,
                used_object_materials: HashSet::new(),
                skins: &self.skins,
                palette_index: &palette_index,
                bridge,
                lod_palettes: &mut self.lod_palettes,
                lod_palette_index: HashMap::new(),
                first_person_head: None,
                shadow_only: Vec::new(),
            };
            let [scene_motion, game_motion, capture_motion] = &mut self.motion;
            append_world_draws(
                renderer,
                world,
                &scene_view.frame,
                (scene_view.eye(), scene_view.camera.fov_narrow),
                &mut self.scene_lod,
                &mut resources,
                scene_motion,
                &mut self.scene_draws,
                Some(&mut self.scene_masks),
                scene_material_drag,
            )?;
            if play_bridge.is_some()
                && game_motion.source == Some((Some(world.active_camera()), true))
            {
                resources.first_person_head =
                    engine_scene_render::character::first_person_head(world);
            }
            append_world_draws(
                renderer,
                world,
                &game_view.frame,
                (game_view.eye(), game_view.camera.fov_narrow),
                &mut self.game_lod,
                &mut resources,
                game_motion,
                &mut self.game_draws,
                None,
                None,
            )?;
            resources.first_person_head = None;
            if !resources.shadow_only.is_empty() {
                renderer.set_shadow_only_draws(
                    Some(self.game_viewport),
                    0,
                    std::mem::take(&mut resources.shadow_only).into(),
                );
            }
            if let Some(view) = capture_view {
                append_world_draws(
                    renderer,
                    world,
                    &view.frame,
                    (view.eye(), view.camera.fov_narrow),
                    &mut self.capture_lod,
                    &mut resources,
                    capture_motion,
                    &mut self.capture_draws,
                    None,
                    None,
                )?;
            }
            self.probe_draws = if bake_probes {
                Some(probe_draws(renderer, world, frame, &mut resources)?)
            } else {
                None
            };
            append_particle_parts(
                renderer,
                world,
                frame,
                &self.particle_emitters,
                &mut self.particle_frames,
                &mut resources,
                &mut self.reported_particle_parts,
                log,
            )?;
            resources.used_object_materials
        };
        self.ribbons = self.ribbon_builder.build(world, |handle| {
            let id = |path: Option<&VirtualPath>| {
                path.and_then(|path| asset_materials.get(path.as_str()))
                    .map(|(_, id)| *id)
            };
            let mesh = world.spline_mesh(handle);
            let trail = world.trail_renderer(handle);
            RibbonMaterials {
                spline_mesh: id(mesh.and_then(|mesh| mesh.material.as_ref())),
                trail: id(trail.and_then(|trail| trail.material.as_ref())),
            }
        });
        let obstacles = std::cell::OnceCell::new();
        let [scene, game, capture] = &mut self.leaves;
        for (simulation, draws, view, terrains) in [
            (
                scene,
                &mut self.scene_draws,
                Some(scene_view),
                scene_terrain_frames,
            ),
            (game, &mut self.game_draws, Some(game_view), terrain_frames),
            (
                capture,
                &mut self.capture_draws,
                capture_view,
                terrain_frames,
            ),
        ] {
            let Some(view) = view else {
                *simulation = Default::default();
                continue;
            };
            let cards = simulation.update(
                renderer,
                draws,
                terrains,
                view.origin(),
                view.camera.position,
                scene_time,
                engine_scene_render::scene_wind(world.wind()),
                || obstacles.get_or_init(|| engine_scene_render::leaves::obstacles(world)),
            );
            draws.extend(cards);
        }
        let mut used_placement_materials = HashSet::new();
        if let Some((preview, ghost)) = &self.placement.active
            && let Some(offset) = preview.position.in_view(scene_view.origin())
        {
            let mut placement_resources = DrawResources {
                models: &self.models,
                textures: &self.textures,
                asset_materials: &asset_materials,
                error_material: self.error_material,
                object_materials: &mut self.placement_materials,
                used_object_materials: HashSet::new(),
                skins: &HashMap::new(),
                palette_index: &HashMap::new(),
                bridge: None,
                lod_palettes: &mut Vec::new(),
                lod_palette_index: HashMap::new(),
                first_person_head: None,
                shadow_only: Vec::new(),
            };
            let start = self.scene_draws.len();
            // The origin-relative cached prefab gives the same LOD as placing it at offset.
            let eye = scene_view.camera.position - Vec3::from_array(offset);
            append_world_draws(
                renderer,
                &ghost.world,
                &ghost.frame,
                (eye.into(), scene_view.camera.fov_narrow),
                &mut LodSelector::default(),
                &mut placement_resources,
                &mut MotionHistory::default(),
                &mut self.scene_draws,
                None,
                None,
            )?;
            used_placement_materials = placement_resources.used_object_materials;
            for draw in &mut self.scene_draws[start..] {
                let [x, y, z, _] = draw.model[3];
                draw.position = Some(preview.position.translated([x, y, z].map(f64::from)));
                for (component, offset) in draw.model[3].iter_mut().zip(offset) {
                    *component += offset;
                }
                draw.previous_model = None;
                draw.casts_shadow = false;
            }
        }
        let stale_placement = self
            .placement_materials
            .keys()
            .filter(|key| !used_placement_materials.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        for key in stale_placement {
            if let Some((_, material)) = self.placement_materials.remove(&key) {
                renderer.destroy_material(material)?;
            }
        }
        let stale = self
            .object_materials
            .keys()
            .filter(|key| !used_object_materials.contains(*key))
            .cloned()
            .collect::<Vec<_>>();
        for key in stale {
            if let Some((_, material)) = self.object_materials.remove(&key) {
                renderer.destroy_material(material)?;
            }
        }
        let stale_assets = self
            .asset_materials
            .keys()
            .filter(|path| !active_asset_paths.contains(*path))
            .cloned()
            .collect::<Vec<_>>();
        for path in stale_assets {
            if let Some(material) = self.asset_materials.remove(&path) {
                renderer.destroy_material(material.id)?;
            }
        }
        self.retire_unused_surface_shaders(renderer, preview_shader_path)?;
        if let Some(model) =
            grid.and_then(|(eye, distance)| grid_model(eye, scene_view.origin(), distance))
        {
            let grid = match self.grid {
                Some(grid) => grid,
                None => {
                    let (vertices, indices) = grid_mesh();
                    let grid = renderer.create_mesh(&vertices, &indices)?;
                    self.grid = Some(grid);
                    grid
                }
            };
            let grid_material = match self.grid_material {
                Some(material) => material,
                None => {
                    let shader = renderer.create_surface_shader(&grid_surface_source())?;
                    self.grid_shader = Some(shader);
                    let material = renderer.create_material(&Material {
                        shader: Some(shader),
                        alpha_mode: AlphaMode::Blend,
                        double_sided: true,
                        ..Material::default()
                    })?;
                    self.grid_material = Some(material);
                    material
                }
            };
            self.scene_draws.push(DrawCommand {
                position: Some(WorldPoint::from_view(
                    scene_view.origin(),
                    model.w_axis.truncate().to_array(),
                )),
                layer: 0,
                is_static: false,
                wetness: None,
                ripple_strength: None,
                mesh: grid,
                material: Some(grid_material),
                model: model.to_cols_array_2d(),
                previous_model: None,
                mesh_lod: 0,
                lod_level: 0,
                casts_shadow: false,
                skin: None,
            });
        }
        Ok(())
    }

    /// Освобождает все экземпляры скиннинга; вызывается перед заменой, сбросом моделей и закрытием.
    pub fn release_skins(&mut self, renderer: &mut Renderer) -> Result<(), RenderError> {
        for (_, skin) in self.skins.drain() {
            release_skin(renderer, skin)?;
        }
        Ok(())
    }

    /// Продвигает мост превью редактора, применяет превью выбранного объекта и синхронизирует
    /// скиннинг. Во время Play время ведёт сессия, и этот метод не вызывается.
    pub fn sync_animation(
        &mut self,
        renderer: &mut Renderer,
        assets: &Assets,
        models: &HashMap<String, Arc<Model>>,
        world: &World,
        preview: Option<(ObjectHandle, &mut AnimationPreview)>,
        warnings: &mut Vec<String>,
    ) -> Result<(), RenderError> {
        let dt = self.animation.frame_seconds();
        let epoch = self.model_generation;
        let versions = &self.model_versions;
        self.animation.advance(
            world,
            epoch,
            |path| versions.get(path).copied().unwrap_or(0),
            dt,
            preview,
            warnings,
            |world, clips| {
                project_preview_bridge(
                    world,
                    models,
                    |path| is_failed_model(&self.models, &self.failed_reloads, path),
                    assets,
                    clips,
                )
            },
        );
        self.sync_skins(renderer, world)?;
        self.report_palette_mismatches(None, warnings);
        Ok(())
    }

    /// Предупреждает один раз о каждом объекте, чья палитра моста не совпала с числом костей
    /// меша: такой объект рисуется без скиннинга и не валит кадр. Проверяется `play` (мост Play),
    /// а без него — мост превью. Предупреждение снимается, когда несоответствие исчезает.
    pub fn report_palette_mismatches(
        &mut self,
        play: Option<&AnimationBridge>,
        warnings: &mut Vec<String>,
    ) {
        let mismatched = match play.or(self.animation.bridge()) {
            Some(bridge) => palette_mismatches(&self.skins, bridge),
            None => Vec::new(),
        };
        warnings.extend(mismatch_warnings(
            &mut self.skin_mismatch_reported,
            mismatched,
        ));
    }

    /// Сведения превью объекта для инспектора.
    pub fn preview_status(&self, object: ObjectHandle, motion: Option<&str>) -> PreviewStatus {
        self.animation.status(object, motion)
    }

    /// Приводит экземпляры скиннинга к аниматорам мира: объект с аниматором и скелетной моделью
    /// получает экземпляр на каждую часть меша. Удаление аниматора или объекта, смена модели и
    /// Undo/Redo проходят через это же планирование.
    pub fn sync_skins(
        &mut self,
        renderer: &mut Renderer,
        world: &World,
    ) -> Result<(), RenderError> {
        let mut wanted: HashMap<ObjectHandle, WantedSkin<MeshId>> = HashMap::new();
        let skinned_meshes = |path: &str| -> Option<(String, Vec<MeshId>)> {
            let model = self.models.get(path)?.as_ref()?;
            model.skeleton.is_some().then(|| {
                let mesh_ids = model.meshes.iter().map(|(id, _, _)| *id).collect();
                (path.to_owned(), mesh_ids)
            })
        };
        for object in world.objects() {
            let (Some(_), Some(mesh)) = (&object.animator, &object.mesh_renderer) else {
                continue;
            };
            let Some((path, mesh_ids)) = skinned_meshes(mesh.model.as_str()) else {
                continue;
            };
            let lod_count = object
                .lod_group
                .as_ref()
                .map_or(0, |group| group.levels.len());
            let lods = (1..=lod_count)
                .map(|level| {
                    lod_model_path(mesh, object.lod_group.as_ref(), level).and_then(skinned_meshes)
                })
                .collect();
            wanted.insert(object.handle, (path, mesh_ids, lods));
        }
        let plan = plan_skin_sync(&self.skins, &wanted);
        for object in plan.release {
            if let Some(skin) = self.skins.remove(&object) {
                release_skin(renderer, skin)?;
            }
        }
        for object in plan.create {
            let Some((model, mesh_ids, lods)) = wanted.remove(&object) else {
                continue;
            };
            let base = self.models.get(&model).and_then(Option::as_ref);
            let joint_count = base.map_or(0, |gpu| gpu.joint_count);
            let lods = lods
                .into_iter()
                .map(|lod| {
                    lod.map(|(path, mesh_ids)| {
                        let remap = base
                            .and_then(|gpu| gpu.skeleton.as_ref())
                            .zip(
                                self.models
                                    .get(&path)
                                    .and_then(Option::as_ref)
                                    .and_then(|gpu| gpu.skeleton.as_ref()),
                            )
                            .and_then(|(base, lod)| PaletteRemap::new(base, lod))
                            .map(Arc::new);
                        (path, mesh_ids, remap)
                    })
                })
                .collect();
            let skin = create_skin(renderer, model, joint_count, mesh_ids, lods, &self.models)?;
            self.skins.insert(object, skin);
        }
        Ok(())
    }

    /// Палитры кадра в порядке, который использует `SkinBinding::palette`. Мост — активный
    /// мост Play, иначе мост редактора.
    pub fn joint_palette_refs<'b>(
        &'b self,
        world: &World,
        play_bridge: Option<&'b AnimationBridge>,
    ) -> Vec<&'b [[[f32; 4]; 4]]> {
        let Some(bridge) = play_bridge.or(self.animation.bridge()) else {
            return Vec::new();
        };
        palette_objects(world, &self.skins, bridge)
            .into_iter()
            .filter_map(|object| bridge.palette(object))
            .chain(self.lod_palettes.iter().map(Vec::as_slice))
            .collect()
    }

    pub fn begin_motion_frame(&mut self, game_camera: ObjectHandle, playing: bool) {
        if self.playing != playing {
            self.leaves = Default::default();
        }
        self.playing = playing;
        let [scene, game, capture] = &mut self.motion;
        scene.begin_frame(None, playing);
        game.begin_frame(Some(game_camera), playing);
        capture.begin_frame(None, playing);
    }

    /// Итог кадра для историй движения; `drawn` — виды в порядке [`Panel`], вошедшие в кадр.
    pub fn finish_motion_frame(&mut self, drawn: [bool; 3], submitted: bool) {
        for (history, drawn) in self.motion.iter_mut().zip(drawn) {
            history.finish_frame(drawn, submitted);
        }
    }

    /// Шаг частиц текущего кадра для вида, который симулирует их вместо скрытого Game.
    pub fn particle_step(&self) -> f32 {
        self.particle_step
    }

    pub fn preview_time(&self) -> f64 {
        self.screen_shader_started.elapsed().as_secs_f64()
    }

    /// Собирает `Frame` вида `panel`; `with_grid` включает настройки картинки Scene.
    #[allow(clippy::too_many_arguments)]
    pub fn frame<'a>(
        &'a self,
        panel: Panel,
        scene: &'a ViewScene,
        width: u32,
        height: u32,
        settings: CameraSettings,
        post: &PostProcessSettings,
        screens: &[ScreenShaderRef],
        scene_has_light: bool,
        shadow_cascades: &'a [[[f32; 4]; 4]],
        joint_palettes: &'a [&'a [[[f32; 4]; 4]]],
        with_grid: bool,
        debug_view: DebugView,
        terrains: &'a [TerrainFrame],
        reflection_probes: &'a [ReflectionProbe],
        scene_time: f64,
        wind: engine_scene::SceneWind,
    ) -> Frame<'a> {
        let light = frame_light(&scene.frame.light, scene_has_light);
        let environment = self.frame_environment(scene.frame.environment.as_ref());
        let camera = scene.camera;
        let motion = &self.motion[panel as usize];
        Frame {
            origin: scene.origin(),
            scene_time,
            wind: engine_scene_render::scene_wind(wind),
            joint_palettes,
            clear_color: [
                settings.render.clear_color[0],
                settings.render.clear_color[1],
                settings.render.clear_color[2],
                1.0,
            ],
            camera: FrameCamera {
                view: camera.view().to_cols_array_2d(),
                projection: camera.projection(width, height).to_cols_array_2d(),
                position: camera.position.to_array(),
            },
            environment,
            shadow_cascades,
            light,
            lights: &scene.local_lights,
            light_positions: &scene.frame.local_light_positions,
            local_light_shadows: &scene.local_light_shadows,
            draws: match panel {
                Panel::Scene => &self.scene_draws,
                Panel::Game => &self.game_draws,
                Panel::Capture => &self.capture_draws,
            },
            overlay: &[],
            ui: &[],
            debug_view,
            reset_history: motion.reset_pending || (with_grid && self.scene_drag_resets_history),
            // Симулирует вид, который показывает игру: Scene в редактировании, Game во время Play.
            particles: &self.particle_frames,
            ribbons: self.ribbons.frame(),
            terrains,
            fog_volumes: &scene.fog_volumes,
            reflection_probes,
            probe_draws: self.probe_draws.as_deref(),
            decals: &self.decals[panel as usize],
            particle_step: if with_grid != self.playing {
                self.particle_step
            } else {
                0.0
            },
            view: ViewSettings {
                render_scale: settings.render.render_scale,
                post: render_post_process(post, self.color_lut(post), with_grid),
                screen_shaders: self.screen_shader_view(screens, with_grid),
                anti_aliasing: match settings.render.anti_aliasing {
                    AntiAliasing::Fxaa => RenderAntiAliasing::Fxaa,
                    AntiAliasing::None => RenderAntiAliasing::None,
                    AntiAliasing::Taa => RenderAntiAliasing::Taa,
                    AntiAliasing::Fsr => RenderAntiAliasing::Fsr,
                    AntiAliasing::Dlss => RenderAntiAliasing::Dlss,
                },
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn material_preview_frame(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        library: &MaterialLibrary,
        asset_path: Option<&str>,
        primitive: MaterialPreviewPrimitive,
        yaw: f32,
        pitch: f32,
        zoom: f32,
        log: &mut ConsoleLog,
    ) -> Result<MaterialPreviewDraw, RenderError> {
        let mesh = if let Some(mesh) = self.preview_meshes.get(&primitive) {
            *mesh
        } else {
            let (vertices, indices) = crate::viewport::primitives::mesh(primitive);
            let mesh = renderer.create_mesh(&vertices, &indices)?;
            self.preview_meshes.insert(primitive, mesh);
            mesh
        };
        let error_id = self.ensure_error_material(renderer)?;
        let material = if let Some(path) = asset_path {
            if path.to_ascii_lowercase().ends_with(".rvemat") {
                self.preview_asset_material
                    .as_ref()
                    .filter(|(cached_path, _)| cached_path == path)
                    .map_or(error_id, |(_, material)| *material)
            } else if path.to_ascii_lowercase().ends_with(".rveshader") {
                self.preview_shader_material_id(renderer, project, library, path, log)?
                    .unwrap_or(error_id)
            } else {
                error_id
            }
        } else if let Some(material) = self.preview_default_material {
            material
        } else {
            let material = renderer.create_material(&Material::default())?;
            self.preview_default_material = Some(material);
            material
        };
        let draw = DrawCommand {
            position: None,
            layer: 0,
            is_static: false,
            wetness: None,
            ripple_strength: None,
            mesh,
            material: Some(material),
            model: Mat4::IDENTITY.to_cols_array_2d(),
            previous_model: None,
            mesh_lod: 0,
            lod_level: 0,
            casts_shadow: false,
            skin: None,
        };
        let horizontal = pitch.cos() * zoom;
        let position = Vec3::new(
            yaw.sin() * horizontal,
            pitch.sin() * zoom,
            yaw.cos() * horizontal,
        );
        let camera = Camera {
            position,
            target: Vec3::ZERO,
            up: Vec3::Y,
            fov_narrow: std::f32::consts::FRAC_PI_4,
            near: 0.05,
            far: 100.0,
        };
        let environment = self.ensure_preview_environment(renderer)?;
        Ok(MaterialPreviewDraw {
            draw,
            camera,
            environment: FrameEnvironment {
                id: environment,
                intensity: 0.7,
                rotation: Mat3::IDENTITY.to_cols_array_2d(),
                skybox: false,
            },
        })
    }

    fn ensure_preview_environment(
        &mut self,
        renderer: &mut Renderer,
    ) -> Result<EnvironmentId, RenderError> {
        if let Some(environment) = self.preview_environment {
            return Ok(environment);
        }
        let environment =
            renderer.create_environment(&EnvironmentSource::Procedural(ProceduralSky {
                zenith_color: [0.25, 0.35, 0.55],
                horizon_color: [0.7, 0.72, 0.75],
                ground_color: [0.14, 0.13, 0.12],
                sun_size_deg: 2.0,
                sun_intensity: 1.0,
                sun_direction: [0.4, 0.8, -0.4],
            }))?;
        self.preview_environment = Some(environment);
        Ok(environment)
    }

    fn preview_shader_material_id(
        &mut self,
        renderer: &mut Renderer,
        project: &OpenProject,
        library: &MaterialLibrary,
        path: &str,
        log: &mut ConsoleLog,
    ) -> Result<Option<MaterialId>, RenderError> {
        let Some(shader) = self.ensure_surface_shader(renderer, path, library, log)? else {
            return Ok(None);
        };
        let schema = shader.asset.layout();
        let mut defaults = MaterialAsset::default();
        for layout in &schema.properties {
            if let Some(value) = crate::materials::material_to_toml_value(&layout.property) {
                defaults
                    .properties
                    .insert(layout.property.name.clone(), value);
            }
        }
        let resolved = defaults.resolve(&schema);
        let mut material = resolved_asset_material(&resolved, Some(shader.id));
        let mut texture_revisions = Vec::new();
        for (slot, texture) in resolved.textures.iter().enumerate() {
            let Some((texture_path, color_space)) = texture else {
                continue;
            };
            let render_space = match color_space {
                ShaderColorSpace::Srgb => TextureColorSpace::Srgb,
                ShaderColorSpace::Linear => TextureColorSpace::Linear,
            };
            // Пользовательский шейдер: все текстуры слотов получают роль Color.
            self.sync_texture(
                renderer,
                project,
                log,
                texture_path.as_str(),
                render_space,
                TextureRole::Color,
            )?;
            let texture_id = self
                .textures
                .get(&(
                    texture_path.as_str().to_owned(),
                    render_space,
                    TextureRole::Color,
                ))
                .copied()
                .flatten();
            if let Some(target) = material.user_textures.get_mut(slot) {
                *target = texture_id;
            }
            let revision = self
                .texture_revisions
                .get(&(
                    texture_path.as_str().to_owned(),
                    render_space,
                    TextureRole::Color,
                ))
                .copied()
                .unwrap_or(0);
            texture_revisions.push((
                texture_path.as_str().to_owned(),
                render_space,
                TextureRole::Color,
                revision,
            ));
        }
        let key = AssetMaterialKey {
            material_revision: 0,
            shader_generation: shader.revision,
            texture_revisions,
        };
        if let Some((current_path, current_key, _, id)) = &self.preview_shader_material
            && current_path == path
            && current_key == &key
        {
            return Ok(Some(*id));
        }
        match renderer.create_material(&material) {
            Ok(id) => {
                let previous =
                    self.preview_shader_material
                        .replace((path.to_owned(), key, material, id));
                if let Some((_, _, _, previous)) = previous {
                    renderer.destroy_material(previous)?;
                }
                Ok(Some(id))
            }
            Err(error) if is_resource_error(&error) => {
                self.report_material_error(
                    log,
                    format!("{path}: {error}; используется материал ошибки"),
                );
                Ok(self
                    .preview_shader_material
                    .as_ref()
                    .filter(|(current_path, _, _, _)| current_path == path)
                    .map(|(_, _, _, id)| *id))
            }
            Err(error) => Err(error),
        }
    }

    /// Создаёт, обновляет и удаляет GPU-эмиттеры по компонентам сцены.
    ///
    /// Шаг симуляции — wall-clock время между кадрами. Симулирует вид, который показывает
    /// игру: Scene в режиме редактирования и Game во время Play. Переключение Play перезапускает эмиттеры.
    fn sync_particles(
        &mut self,
        renderer: &mut Renderer,
        world: &World,
        frame: &SceneFrame,
        commands: &ParticleCommandQueue,
        particle_dt: Option<f32>,
    ) -> Result<(), RenderError> {
        // Старые ссылки на эмиттеры могут уйти на замену; при ошибке кадр не должен их использовать.
        self.particle_frames.clear();
        let now = Instant::now();
        self.particle_step = particle_dt.map_or_else(
            || {
                self.particle_clock
                    .map_or(0.0, |previous| (now - previous).as_secs_f32())
            },
            |dt| if dt.is_finite() { dt.max(0.0) } else { 0.0 },
        );
        self.particle_clock = Some(now);
        if self.particles_playing != Some(self.playing) {
            for entry in self.particle_emitters.values() {
                renderer.restart_particle_emitter(entry.id)?;
            }
            self.particles_playing = Some(self.playing);
        }
        let mut frames = Vec::with_capacity(frame.particle_emitters.len());
        let mut live = HashSet::new();
        for instance in &frame.particle_emitters {
            let Some(component) = world.particle_emitter(instance.object) else {
                continue;
            };
            live.insert(instance.object);
            let texture_path = component
                .texture
                .as_ref()
                .map(|path| path.as_str().to_owned());
            let texture = texture_path.as_ref().and_then(|path| {
                self.textures
                    .get(&(path.clone(), TextureColorSpace::Srgb, TextureRole::Color))
                    .copied()
                    .flatten()
            });
            let stale = self
                .particle_emitters
                .get(&instance.object)
                .is_none_or(|entry| {
                    entry.component != *component
                        || entry.texture != texture_path
                        || entry.texture_id != texture
                });
            if stale {
                // Новый эмиттер создаётся до уничтожения старого: при ошибке старый остаётся рабочим.
                let previous = replace_entry(
                    &mut self.particle_emitters,
                    instance.object,
                    || -> Result<EditorParticleEmitter, RenderError> {
                        let id = renderer
                            .create_particle_emitter(particle_emitter_desc(component, texture))?;
                        Ok(EditorParticleEmitter {
                            id,
                            component: component.clone(),
                            texture: texture_path,
                            texture_id: texture,
                        })
                    },
                )?;
                if let Some(old) = previous {
                    renderer.destroy_particle_emitter(old.id)?;
                }
            }
            if let Some(entry) = self.particle_emitters.get(&instance.object) {
                frames.push(ParticleEmitterFrame {
                    emitter: entry.id,
                    position: instance.position,
                    transform: instance.model.to_cols_array_2d(),
                    emitting: instance.emitting,
                    // Части модели добавляет `build_draws`, когда готовы материалы объекта.
                    mesh: instance.mesh.map(|mesh| ParticleMeshFrame {
                        parts: Vec::new(),
                        visible: mesh.visible,
                        wetness: mesh.wetness,
                        ripple_strength: mesh.ripple_strength,
                    }),
                });
            }
        }
        let removed: Vec<ObjectHandle> = self
            .particle_emitters
            .keys()
            .filter(|handle| !live.contains(handle))
            .copied()
            .collect();
        for handle in removed {
            if let Some(old) = self.particle_emitters.remove(&handle) {
                renderer.destroy_particle_emitter(old.id)?;
            }
        }
        for placed in commands.iter() {
            let (object, burst) = match placed.command {
                ParticleCommand::Restart { object } => (object, None),
                ParticleCommand::Burst { object, count } => (object, Some(count)),
            };
            let Some(entry) = self.particle_emitters.get(&object) else {
                continue;
            };
            match burst {
                None => renderer.restart_particle_emitter(entry.id)?,
                Some(count) => {
                    renderer.emit_particle_burst(
                        entry.id,
                        count,
                        placed.position,
                        placed.transform,
                    )?;
                }
            }
        }
        self.particle_frames = frames;
        Ok(())
    }

    pub fn sync_environment(
        &mut self,
        renderer: &mut Renderer,
        state: Option<&EnvironmentState>,
        log: &mut ConsoleLog,
    ) -> Result<(), RenderError> {
        let Some(state) = state else {
            if let Some((_, environment)) = self.current_environment.take() {
                renderer.destroy_environment(environment)?;
            }
            self.failed_environment = None;
            return Ok(());
        };
        let key = editor_environment_key(state);
        if self
            .current_environment
            .as_ref()
            .is_some_and(|(current, _)| current == &key)
        {
            return Ok(());
        }
        if self.failed_environment.as_ref() == Some(&key) {
            return Ok(());
        }
        if let Some(path) = &state.component.hdr
            && !self.environment_sources.contains_key(path.as_str())
        {
            // HDR ещё декодируется в фоне: остаётся прежнее окружение или окружение по умолчанию.
            return Ok(());
        }
        let source = if let Some(path) = &state.component.hdr {
            self.environment_sources
                .get(path.as_str())
                .and_then(Option::as_ref)
                .map(|source| renderer.create_environment(source))
        } else {
            editor_procedural_sky(state)
                .map(|sky| renderer.create_environment(&EnvironmentSource::Procedural(sky)))
        };
        match source {
            Some(Ok(environment)) => {
                let transition = environment_transition(
                    self.current_environment
                        .as_ref()
                        .map(|(current, _)| current),
                    &key,
                    EnvironmentCreation::Success,
                );
                debug_assert_eq!(transition, EnvironmentTransition::Replace);
                let previous = self.current_environment.replace((key, environment));
                self.failed_environment = None;
                if let Some((_, previous)) = previous {
                    renderer.destroy_environment(previous)?;
                }
            }
            Some(Err(error)) if is_resource_error(&error) => {
                let transition = environment_transition(
                    self.current_environment
                        .as_ref()
                        .map(|(current, _)| current),
                    &key,
                    EnvironmentCreation::ResourceError,
                );
                let path = state
                    .component
                    .hdr
                    .as_ref()
                    .map_or("environment", VirtualPath::as_str);
                if transition == EnvironmentTransition::Keep {
                    log.error(format!("{path}: {error}; сохранено прежнее окружение"));
                } else {
                    log.error(format!("{path}: {error}"));
                    if let Some((_, previous)) = self.current_environment.take() {
                        renderer.destroy_environment(previous)?;
                    }
                }
                self.failed_environment = Some(key);
            }
            Some(Err(error)) => return Err(error),
            None => {
                let transition = environment_transition(
                    self.current_environment
                        .as_ref()
                        .map(|(current, _)| current),
                    &key,
                    EnvironmentCreation::MissingSource,
                );
                let path = state
                    .component
                    .hdr
                    .as_ref()
                    .map_or("environment", VirtualPath::as_str);
                if transition == EnvironmentTransition::Keep {
                    log.error(format!(
                        "{path}: источник окружения недоступен; сохранено прежнее окружение"
                    ));
                } else {
                    log.error(format!("{path}: источник окружения недоступен"));
                    if let Some((_, previous)) = self.current_environment.take() {
                        renderer.destroy_environment(previous)?;
                    }
                }
                self.failed_environment = Some(key);
            }
        }
        Ok(())
    }

    fn frame_environment(&self, state: Option<&EnvironmentState>) -> Option<FrameEnvironment> {
        let state = state?;
        let key = editor_environment_key(state);
        let (_, id) = self
            .current_environment
            .as_ref()
            .filter(|(current, _)| current == &key)?;
        Some(FrameEnvironment {
            id: *id,
            intensity: state.component.intensity,
            rotation: state.rotation,
            skybox: state.component.skybox,
        })
    }

    pub fn shadow_cascades(
        camera: Camera,
        origin: ViewOrigin,
        width: u32,
        height: u32,
        light: &LightState,
        scene_has_light: bool,
    ) -> Vec<[[f32; 4]; 4]> {
        if !scene_has_light {
            return Vec::new();
        }
        let Some(settings) = light.shadow else {
            return Vec::new();
        };
        cascade_view_projections(
            camera,
            origin,
            width.max(1) as f32 / height.max(1) as f32,
            Vec3::from_array(light.direction),
            settings,
            SHADOW_MAP_RESOLUTION,
        )
        .into_iter()
        .map(|matrix| matrix.to_cols_array_2d())
        .collect()
    }
}

/// Последний отправленный кадр панели Scene: камера, точка отсчёта и всё, что нужно, чтобы щелчок
/// относился к показанной картинке, даже если камера с тех пор сменила сектор.
#[derive(Clone, Debug)]
pub(crate) struct ShownScene {
    pub origin: ViewOrigin,
    pub camera: Camera,
    pub size: [u32; 2],
    /// Выбор LOD по id объектов.
    pub lods: HashMap<String, ScenePickLod>,
    /// Части с альфа-маской: видимость пикселя в них решает глубина кадра.
    pub masks: HashSet<(ObjectHandle, usize)>,
}

/// Сфера модели уровня 0 и уровень, нарисованный в панели Scene прошлым кадром.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ScenePickLod {
    pub sphere: Option<LodSphere>,
    pub level: Option<Option<usize>>,
}

/// Сфера модели уровня 0; `None`, пока модель не загружена.
fn lod_sphere(
    models: &HashMap<String, Option<GpuModel>>,
    object: &WorldObject,
) -> Option<LodSphere> {
    let model = object.mesh_renderer.as_ref()?.model.as_str();
    let (min, max) = models.get(model)?.as_ref()?.bounds?;
    Some(LodSphere::from_bounds(min, max))
}

pub(crate) fn lod_model_path<'a>(
    mesh: &'a MeshRenderer,
    group: Option<&'a LodGroup>,
    level: usize,
) -> Option<&'a str> {
    if level == 0 {
        return Some(mesh.model.as_str());
    }
    let model = group?.levels.get(level - 1)?.model.as_str();
    Some(model.strip_prefix('/').unwrap_or(model))
}

fn lod_texture_path<'a>(
    mesh: &'a MeshRenderer,
    group: Option<&'a LodGroup>,
    level: usize,
) -> Option<&'a str> {
    let texture = if level == 0 {
        mesh.texture.as_ref().map(|path| path.as_str())
    } else {
        group?
            .levels
            .get(level - 1)?
            .texture
            .as_deref()
            .or_else(|| mesh.texture.as_ref().map(|path| path.as_str()))
    }?;
    Some(texture.strip_prefix('/').unwrap_or(texture))
}

struct DrawResources<'a> {
    first_person_head: Option<(ObjectHandle, &'a str)>,
    shadow_only: Vec<usize>,
    models: &'a HashMap<String, Option<GpuModel>>,
    textures: &'a HashMap<EditorTextureKey, Option<TextureId>>,
    asset_materials: &'a HashMap<String, (Material, MaterialId)>,
    error_material: Option<MaterialId>,
    object_materials: &'a mut ObjectMaterialCache,
    used_object_materials: HashSet<ObjectMaterialKey>,
    /// Экземпляры скиннинга и индексы палитр кадра по объекту.
    skins: &'a HashMap<ObjectHandle, SkinnedObject>,
    palette_index: &'a HashMap<ObjectHandle, u32>,
    /// Мост кадра и палитры уровней LOD, переведённые из его палитр по запросу видов.
    bridge: Option<&'a AnimationBridge>,
    lod_palettes: &'a mut Vec<Vec<[[f32; 4]; 4]>>,
    lod_palette_index: HashMap<(ObjectHandle, usize), u32>,
}

impl DrawResources<'_> {
    /// Привязка скиннинга части `mesh_index` уровня `level`. Палитра уровня LOD строится один
    /// раз за кадр и идёт после палитр моста. Уровень без палитры моста той же длины, что скелет
    /// объекта, или без перевода костей рисуется без скиннинга.
    fn skin_binding(
        &mut self,
        object: ObjectHandle,
        level: usize,
        mesh_index: usize,
    ) -> Option<SkinBinding> {
        let skin = self.skins.get(&object)?;
        let base_index = *self.palette_index.get(&object)?;
        if level == 0 {
            return Some(SkinBinding {
                instance: skin.instances.get(mesh_index).copied().flatten()?,
                palette: base_index,
            });
        }
        let lod = skin.lods.get(level - 1)?.as_ref()?;
        let instance = lod.instances.get(mesh_index).copied().flatten()?;
        let palette = match self.lod_palette_index.get(&(object, level)) {
            Some(index) => *index,
            None => {
                let base = self.bridge?.palette(object)?;
                let mut out = Vec::new();
                if !lod.remap.as_ref()?.apply(base, &mut out) {
                    return None;
                }
                self.lod_palettes.push(out);
                let index = (self.palette_index.len() + self.lod_palettes.len() - 1) as u32;
                self.lod_palette_index.insert((object, level), index);
                index
            }
        };
        Some(SkinBinding { instance, palette })
    }
}

/// Назначенный на часть дерева Lit-материал сохраняет шейдер деревьев модели, как в runtime:
/// иначе эта часть стояла бы на месте, пока остальные качаются.
fn with_model_tree(material: Material, tree: Option<TreeSurface>, custom_shader: bool) -> Material {
    Material {
        tree: if custom_shader { material.tree } else { tree },
        ..material
    }
}

// Both viewports can reference the same model with different LOD textures in one frame.
fn object_material_key(
    object: ObjectHandle,
    model_path: &str,
    level: usize,
    mesh_index: usize,
) -> ObjectMaterialKey {
    ObjectMaterialKey {
        object,
        model: model_path.to_owned(),
        level,
        part: mesh_index,
        preview: false,
    }
}

fn drag_material_for_part<'a>(
    drag: Option<&'a SceneMaterialDrag>,
    object: &str,
    part: usize,
) -> Option<&'a VirtualPath> {
    drag.filter(|drag| drag.object == object && drag.part == part)
        .map(|drag| &drag.path)
}

#[allow(clippy::too_many_arguments)]
fn append_world_draws(
    renderer: &mut Renderer,
    world: &World,
    frame: &SceneFrame,
    view: (ViewEye, f32),
    lod: &mut LodSelector,
    resources: &mut DrawResources<'_>,
    motion_history: &mut MotionHistory,
    draws: &mut Vec<DrawCommand>,
    mut masks: Option<&mut HashSet<(ObjectHandle, usize)>>,
    scene_material_drag: Option<&SceneMaterialDrag>,
) -> Result<(), RenderError> {
    let models = resources.models;
    let sphere = |object: &WorldObject| {
        let thresholds = object
            .mesh_renderer
            .as_ref()
            .and_then(|mesh| models.get(mesh.model.as_str()))
            .and_then(Option::as_ref)
            .map_or(&[][..], |m| m.lod_thresholds.as_slice());
        (lod_sphere(models, object), thresholds)
    };
    for (instance, level) in visible_mesh_levels(world, frame, view, lod, sphere) {
        append_object_draws(
            renderer,
            world,
            instance,
            level,
            resources,
            motion_history,
            draws,
            masks.as_deref_mut(),
            scene_material_drag,
        )?;
    }
    lod.finish_frame();
    Ok(())
}

/// Угол грани куба зонда.
const PROBE_FACE_FOV: f32 = std::f32::consts::FRAC_PI_2;

/// Статические меши для запекания каждого зонда. Уровень детализации выбирается от центра зонда,
/// поэтому отражение не зависит от камер панелей.
fn probe_draws(
    renderer: &mut Renderer,
    world: &World,
    frame: &SceneFrame,
    resources: &mut DrawResources<'_>,
) -> Result<Vec<ProbeDraw>, RenderError> {
    let mut result = Vec::new();
    for probe in &frame.reflection_probes {
        let origin = probe
            .position
            .exact()
            .map_or(ViewOrigin::Absolute, ViewOrigin::around);
        let Some(center) = probe.position.in_view(origin) else {
            continue;
        };
        let eye = ViewEye {
            origin,
            position: Vec3::from_array(center),
        };
        let mut draws = Vec::new();
        append_world_draws(
            renderer,
            world,
            frame,
            (eye, PROBE_FACE_FOV),
            &mut LodSelector::default(),
            resources,
            &mut MotionHistory::default(),
            &mut draws,
            None,
            None,
        )?;
        let key = engine_scene_render::reflection_probe(probe).key;
        result.extend(
            draws
                .into_iter()
                .filter(|draw| draw.is_static)
                .map(|draw| ProbeDraw { probe: key, draw }),
        );
    }
    Ok(result)
}

/// Части модели одного экземпляра на уровне `level` с материалами объекта.
#[allow(clippy::too_many_arguments)]
fn append_object_draws(
    renderer: &mut Renderer,
    world: &World,
    instance: &MeshInstance,
    (level, mesh_lod): (usize, u8),
    resources: &mut DrawResources<'_>,
    motion_history: &mut MotionHistory,
    draws: &mut Vec<DrawCommand>,
    mut masks: Option<&mut HashSet<(ObjectHandle, usize)>>,
    scene_material_drag: Option<&SceneMaterialDrag>,
) -> Result<(), RenderError> {
    let Some(object) = world.object(instance.object) else {
        return Ok(());
    };
    let Some(mesh) = &object.mesh_renderer else {
        return Ok(());
    };
    let Some(model_path) = lod_model_path(mesh, object.lod_group.as_ref(), level) else {
        return Ok(());
    };
    let Some(Some(model)) = resources.models.get(model_path) else {
        return Ok(());
    };
    let replacement = lod_texture_path(mesh, object.lod_group.as_ref(), level).and_then(|path| {
        resources
            .textures
            .get(&(path.to_owned(), TextureColorSpace::Srgb, TextureRole::Color))
            .copied()
            .flatten()
    });
    if let Some(head) = resources.first_person_head {
        model.skinned_parts.append_shadow_only(
            object,
            head,
            || {
                let lod = if level == 0 {
                    None
                } else {
                    let skin = resources.skins.get(&instance.object)?;
                    Some(skin.lods.get(level - 1)?.as_ref()?.remap.as_deref()?)
                };
                resources
                    .bridge?
                    .remapped_subtree(instance.object, head.1, lod)
            },
            draws.len(),
            &mut resources.shadow_only,
        );
    }
    for (mesh_index, (mesh_id, base_material, base_material_id)) in model.meshes.iter().enumerate()
    {
        // Путь из set_material заменяет слоты всех частей, как в runtime.
        let preview = drag_material_for_part(scene_material_drag, &object.id, mesh_index);
        let slot = world
            .mesh_material_path(instance.object)
            .or(preview)
            .or_else(|| mesh.materials.get(mesh_index).and_then(Option::as_ref));
        let assigned = slot.and_then(|path| resources.asset_materials.get(path.as_str()));
        let tree = base_material.tree;
        let (shared_material, base_material_id) = assigned
            .map_or((*base_material, *base_material_id), |(material, id)| {
                (*material, *id)
            });
        let custom_shader =
            shared_material.shader.is_some() || resources.error_material == Some(base_material_id);
        let base_material = with_model_tree(shared_material, tree, custom_shader);
        let override_material = mesh.material.as_ref();
        let mr_texture = override_material
            .and_then(|material| material.metallic_roughness_texture.as_ref())
            .and_then(|path| {
                resources
                    .textures
                    .get(&(
                        path.as_str().to_owned(),
                        TextureColorSpace::Linear,
                        TextureRole::Color,
                    ))
                    .copied()
                    .flatten()
            });
        let normal_texture = override_material
            .and_then(|material| material.normal_texture.as_ref())
            .and_then(|path| {
                resources
                    .textures
                    .get(&(
                        path.as_str().to_owned(),
                        TextureColorSpace::Linear,
                        TextureRole::Normal,
                    ))
                    .copied()
                    .flatten()
            });
        let emissive_texture = override_material
            .and_then(|material| material.emissive_texture.as_ref())
            .and_then(|path| {
                resources
                    .textures
                    .get(&(
                        path.as_str().to_owned(),
                        TextureColorSpace::Srgb,
                        TextureRole::Color,
                    ))
                    .copied()
                    .flatten()
            });
        let occlusion_texture = override_material
            .and_then(|material| material.occlusion_texture.as_ref())
            .and_then(|path| {
                resources
                    .textures
                    .get(&(
                        path.as_str().to_owned(),
                        TextureColorSpace::Linear,
                        TextureRole::Color,
                    ))
                    .copied()
                    .flatten()
            });
        let resolved = if custom_shader {
            base_material
        } else {
            resolve_material(
                base_material,
                replacement,
                override_material,
                mr_texture,
                normal_texture,
                emissive_texture,
                occlusion_texture,
            )
        };
        if let Some(masks) = masks.as_deref_mut()
            && matches!(resolved.alpha_mode, AlphaMode::Mask { .. })
        {
            masks.insert((instance.object, mesh_index));
        }
        let material_id = if resolved == shared_material {
            base_material_id
        } else {
            // Keep the transient preview combination distinct from Game/capture's material.
            let mut key = object_material_key(instance.object, model_path, level, mesh_index);
            key.preview = preview.is_some();
            resources.used_object_materials.insert(key.clone());
            match resources.object_materials.get(&key) {
                Some((cached, id)) if *cached == resolved => *id,
                previous => {
                    let id = renderer.create_material(&resolved)?;
                    if let Some((_, old_id)) = previous {
                        renderer.destroy_material(*old_id)?;
                    }
                    resources.object_materials.insert(key, (resolved, id));
                    id
                }
            }
        };
        let skin = resources.skin_binding(instance.object, level, mesh_index);
        draws.push(DrawCommand {
            position: Some(instance.position),
            layer: instance.layer,
            is_static: world.is_static(instance.object).unwrap_or(false),
            wetness: instance.wetness,
            ripple_strength: instance.ripple_strength,
            mesh: *mesh_id,
            material: Some(material_id),
            model: instance.model.to_cols_array_2d(),
            previous_model: motion_history.previous_model(instance.object),
            mesh_lod,
            lod_level: u8::try_from(level).unwrap_or(u8::MAX).max(mesh_lod),
            casts_shadow: true,
            skin,
        });
        let placed = PlacedModel {
            position: instance.position,
            model: instance.model.to_cols_array_2d(),
        };
        motion_history.record_current(instance.object, placed);
    }
    Ok(())
}

/// Добавляет эмиттерам частиц-мешей части модели их объектов. О части с неподдерживаемым
/// материалом сообщает один раз на объект и материал; renderer её пропускает.
#[allow(clippy::too_many_arguments)]
fn append_particle_parts(
    renderer: &mut Renderer,
    world: &World,
    frame: &SceneFrame,
    emitters: &HashMap<ObjectHandle, EditorParticleEmitter>,
    frames: &mut [ParticleEmitterFrame],
    resources: &mut DrawResources<'_>,
    reported: &mut HashSet<(ObjectHandle, MaterialId)>,
    log: &mut ConsoleLog,
) -> Result<(), RenderError> {
    for instance in &frame.particle_emitters {
        let Some(mesh) = emitters
            .get(&instance.object)
            .and_then(|entry| frames.iter_mut().find(|frame| frame.emitter == entry.id))
            .and_then(|frame| frame.mesh.as_mut())
        else {
            continue;
        };
        let model = MeshInstance {
            layer: 0,
            object: instance.object,
            position: instance.position,
            wetness: None,
            ripple_strength: None,
            model: instance.model,
        };
        let mut draws = Vec::new();
        // `lod_group` рядом с таким эмиттером запрещён, поэтому уровень всегда нулевой.
        append_object_draws(
            renderer,
            world,
            &model,
            (0, 0),
            resources,
            &mut MotionHistory::default(),
            &mut draws,
            None,
            None,
        )?;
        for draw in &draws {
            if let Some(material) = draw.material
                && !renderer.supports_particle_mesh(material)
                && reported.insert((instance.object, material))
            {
                let id = world
                    .object(instance.object)
                    .map_or("", |object| object.id.as_str());
                log.warn(format!(
                    "{id}: частицы-меши пропускают часть модели; её материал должен быть Lit без Blend, custom shader и дерева"
                ));
            }
        }
        mesh.parts = draws
            .iter()
            .map(|draw| ParticleMeshPart {
                mesh: draw.mesh,
                material: draw.material,
            })
            .collect();
    }
    Ok(())
}

/// Мешевые экземпляры кадра с уровнем LOD для глаза и угла обзора одного вида. Объект, отсечённый
/// `cull_distance` этого вида, пропускается; список кадра при этом не фильтруется по камерам.
fn visible_mesh_levels<'a>(
    world: &'a World,
    frame: &'a SceneFrame,
    (eye, fov_narrow): (ViewEye, f32),
    lod: &'a mut LodSelector,
    sphere: impl Fn(&WorldObject) -> (Option<LodSphere>, &'a [f32]) + 'a,
) -> impl Iterator<Item = (&'a MeshInstance, (usize, u8))> + 'a {
    frame.meshes.iter().filter_map(move |instance| {
        let object = world.object(instance.object)?;
        let (bounds, thresholds) = sphere(object);
        let level = lod.select(world, instance.object, bounds, eye, fov_narrow)?;
        let stream =
            lod.select_embedded(world, instance.object, bounds, eye, fov_narrow, thresholds);
        Some((instance, (level, stream)))
    })
}

/// Объекты, у которых есть экземпляры скиннинга и палитра моста той же длины, что число
/// костей меша, по порядку handle. Объект с другой длиной палитры рисуется статично.
fn palette_objects<M, S>(
    world: &World,
    skins: &HashMap<ObjectHandle, SkinnedObject<M, S>>,
    bridge: &AnimationBridge,
) -> Vec<ObjectHandle> {
    let mut objects: Vec<ObjectHandle> = skins
        .iter()
        .filter(|(object, skin)| {
            world.object(**object).is_some_and(|item| item.mesh_visible)
                && world.active_in_hierarchy(**object) == Some(true)
                && bridge.joint_count(**object) == Some(skin.joint_count as usize)
        })
        .map(|(object, _)| *object)
        .collect();
    objects.sort_by_key(|object| object.index());
    objects
}

/// Объекты с палитрой моста, чья длина не совпадает с числом костей меша, и их модели.
fn palette_mismatches<M, S>(
    skins: &HashMap<ObjectHandle, SkinnedObject<M, S>>,
    bridge: &AnimationBridge,
) -> Vec<(ObjectHandle, String)> {
    let mut mismatched: Vec<(ObjectHandle, String)> = skins
        .iter()
        .filter(|(object, skin)| {
            bridge
                .joint_count(**object)
                .is_some_and(|count| count != skin.joint_count as usize)
        })
        .map(|(object, skin)| (*object, skin.model.clone()))
        .collect();
    mismatched.sort_by_key(|(object, _)| object.index());
    mismatched
}

/// Предупреждения о несовпадении палитры, которые ещё не выводились. Объект, у которого
/// несовпадение исчезло, снимается из `reported`: повторное несовпадение даст предупреждение снова.
fn mismatch_warnings(
    reported: &mut HashSet<ObjectHandle>,
    mismatched: Vec<(ObjectHandle, String)>,
) -> Vec<String> {
    reported.retain(|object| mismatched.iter().any(|(mismatch, _)| mismatch == object));
    let mut warnings = Vec::new();
    for (object, model) in mismatched {
        if reported.insert(object) {
            warnings.push(format!(
                "{model}: число костей палитры не совпадает с мешем; объект рисуется без скиннинга"
            ));
        }
    }
    warnings
}

/// Индекс палитры каждого объекта: тот же порядок, что у `joint_palette_refs`.
fn palette_indices<M, S>(
    world: &World,
    skins: &HashMap<ObjectHandle, SkinnedObject<M, S>>,
    bridge: Option<&AnimationBridge>,
) -> HashMap<ObjectHandle, u32> {
    bridge.map_or_else(HashMap::new, |bridge| {
        palette_objects(world, skins, bridge)
            .into_iter()
            .enumerate()
            .map(|(index, object)| (object, index as u32))
            .collect()
    })
}

/// Создаёт по экземпляру скиннинга на каждую часть модели и каждого уровня LOD с переводом
/// палитры; при ошибке уже созданные освобождаются.
fn create_skin(
    renderer: &mut Renderer,
    model: String,
    joint_count: u32,
    mesh_ids: Vec<MeshId>,
    lods: Vec<Option<NewLodSkin>>,
    models: &HashMap<String, Option<GpuModel>>,
) -> Result<SkinnedObject, RenderError> {
    let mut create = |path: &str, index: usize, id| {
        let skinned = models
            .get(path)
            .and_then(Option::as_ref)
            .is_some_and(|m| m.skinned_parts.skinned.get(index) == Some(&true));
        skinned
            .then(|| renderer.create_skin_instance(id))
            .transpose()
    };
    let mut skin = SkinnedObject {
        model,
        joint_count,
        mesh_ids,
        instances: Vec::new(),
        lods: Vec::with_capacity(lods.len()),
    };
    let created = (|| {
        for index in 0..skin.mesh_ids.len() {
            let instance = create(&skin.model, index, skin.mesh_ids[index])?;
            skin.instances.push(instance);
        }
        for lod in lods {
            let Some((model, mesh_ids, remap)) = lod else {
                skin.lods.push(None);
                continue;
            };
            let mut level = LodSkin {
                model,
                mesh_ids,
                instances: Vec::new(),
                remap,
            };
            if level.remap.is_some() {
                for index in 0..level.mesh_ids.len() {
                    match create(&level.model, index, level.mesh_ids[index]) {
                        Ok(instance) => level.instances.push(instance),
                        Err(error) => {
                            skin.lods.push(Some(level));
                            return Err(error);
                        }
                    }
                }
            }
            skin.lods.push(Some(level));
        }
        Ok(())
    })();
    match created {
        Ok(()) => Ok(skin),
        Err(error) => {
            release_skin(renderer, skin)?;
            Err(error)
        }
    }
}

fn release_skin(renderer: &mut Renderer, skin: SkinnedObject) -> Result<(), RenderError> {
    let lod_instances = skin
        .lods
        .into_iter()
        .flatten()
        .flat_map(|level| level.instances);
    for instance in skin.instances.into_iter().chain(lod_instances).flatten() {
        renderer.destroy_skin_instance(instance)?;
    }
    Ok(())
}

/// Что сделать с экземплярами скиннинга, чтобы они соответствовали аниматорам мира.
#[derive(Debug, Default, PartialEq)]
struct SkinSyncPlan {
    /// Устаревшие экземпляры: аниматор или объект удалены, модель или набор мешей изменились.
    release: Vec<ObjectHandle>,
    /// Объекты, которым нужны новые экземпляры; сюда входят освобождённые.
    create: Vec<ObjectHandle>,
}

/// Сравнивает экземпляры с желаемым состоянием. `current` — модель и меши уже созданных
/// экземпляров, `wanted` — то же для объектов, которым нужен скиннинг.
fn plan_skin_sync<M: PartialEq, S>(
    current: &HashMap<ObjectHandle, SkinnedObject<M, S>>,
    wanted: &HashMap<ObjectHandle, WantedSkin<M>>,
) -> SkinSyncPlan {
    let mut release: Vec<ObjectHandle> = current
        .iter()
        .filter(|(object, skin)| {
            wanted.get(*object).is_none_or(|(model, mesh_ids, lods)| {
                *model != skin.model
                    || *mesh_ids != skin.mesh_ids
                    || lods.len() != skin.lods.len()
                    || lods.iter().zip(&skin.lods).any(|(wanted, current)| {
                        match (wanted, current) {
                            (None, None) => false,
                            (Some((model, mesh_ids)), Some(current)) => {
                                *model != current.model || *mesh_ids != current.mesh_ids
                            }
                            _ => true,
                        }
                    })
            })
        })
        .map(|(object, _)| *object)
        .collect();
    release.sort_by_key(|object| object.index());
    let mut create: Vec<ObjectHandle> = wanted
        .keys()
        .copied()
        .filter(|object| !current.contains_key(object) || release.contains(object))
        .collect();
    create.sort_by_key(|object| object.index());
    SkinSyncPlan { release, create }
}

/// Модель не загрузилась: в кэше есть пустая запись или загрузка зафиксирована как ошибочная.
fn is_failed_model(
    models: &HashMap<String, Option<GpuModel>>,
    failed_reloads: &HashSet<String>,
    path: &str,
) -> bool {
    models.get(path).is_some_and(Option::is_none) || failed_reloads.contains(path)
}

pub(super) fn destroy_model(renderer: &mut Renderer, model: GpuModel) -> Result<(), RenderError> {
    for (mesh, _, material) in model.meshes {
        renderer.destroy_mesh(mesh)?;
        renderer.destroy_material(material)?;
    }
    for texture in model.textures {
        renderer.destroy_texture(texture)?;
    }
    Ok(())
}

fn cache_update<T>(
    previous: Option<T>,
    result: Result<T, String>,
) -> (Option<T>, Option<T>, Option<String>) {
    let had_previous = previous.is_some();
    match result {
        Ok(current) => (Some(current), previous, None),
        Err(error) if had_previous => (previous, None, Some(error)),
        Err(error) => (None, None, Some(error)),
    }
}

pub(super) fn is_resource_error(error: &RenderError) -> bool {
    matches!(
        error,
        RenderError::InvalidTexture(_)
            | RenderError::InvalidMesh(_)
            | RenderError::InvalidMaterial(_)
            | RenderError::InvalidEnvironment(_)
    )
}

struct ModelReloadPlan {
    cached: HashSet<String>,
    pending: HashSet<String>,
}

fn model_reload_plan<T>(
    changes: &AssetChanges,
    models: &HashMap<String, Option<T>>,
    dependencies: &HashMap<String, Vec<VirtualPath>>,
    failed_reloads: &HashSet<String>,
    pending: &[String],
) -> ModelReloadPlan {
    let unknown_dependencies_changed = changes.rescan
        || changes.model_dependency_paths().next().is_some()
        || !changes.directory_paths.is_empty();
    // У внешнего буфера glTF может быть любое расширение или ни одного. До успешной
    // загрузки точный список зависимостей текущей версии модели неизвестен.
    let retry_unknown = |path: &str| {
        unknown_dependencies_changed
            || (!changes.paths.is_empty() && crate::assets_fs::is_gltf(path))
    };
    let cached = models
        .iter()
        .filter_map(|(path, model)| {
            let dependency_changed = dependencies
                .iter()
                .find(|(candidate, _)| same_virtual_path(candidate, path))
                .is_some_and(|(_, paths)| {
                    paths
                        .iter()
                        .any(|path| key_matches_changes(changes, path.as_str()))
                });
            (changes.rescan
                || key_matches_model(changes, path)
                || dependency_changed
                || ((model.is_none() || failed_reloads.contains(path)) && retry_unknown(path)))
            .then(|| path.clone())
        })
        .collect();
    let pending = pending
        .iter()
        .filter(|path| retry_unknown(path) || key_matches_model(changes, path))
        .cloned()
        .collect();
    ModelReloadPlan { cached, pending }
}

/// Экранный шейдер камеры в кэше редактора.
#[derive(Clone, Copy, Debug)]
struct EditorScreenShader {
    id: Option<ScreenShaderId>,
}

/// LUT постобработки из кэша; ключи — канонические пути без ведущего `/`, поэтому поиск в кадре
/// не выделяет память. LUT, которая не загрузилась, даёт `None`.
fn cached_color_lut(
    luts: &HashMap<String, Option<ColorLutId>>,
    post: &PostProcessSettings,
) -> Option<ColorLutId> {
    let path = post.color_grading.lut.as_deref()?;
    luts.get(path.strip_prefix('/').unwrap_or(path))
        .copied()
        .flatten()
}

/// Читает и разбирает `.cube` из проекта и создаёт LUT renderer.
fn load_color_lut(
    renderer: &mut Renderer,
    project: &OpenProject,
    path: &str,
) -> Result<ColorLutId, String> {
    let file = project
        .assets_dir
        .resolve(path)
        .map_err(|error| format!("/{path}: {error}"))?;
    let source = std::fs::read_to_string(&file).map_err(|error| format!("/{path}: {error}"))?;
    let lut = CubeLut::parse(format!("/{path}"), &source).map_err(|error| error.to_string())?;
    renderer
        .create_color_lut(lut.size(), lut.texels())
        .map_err(|error| format!("/{path}: {error}"))
}

/// Читает `.glsl` из проекта и создаёт шейдер renderer; текст ошибки годится для инспектора.
fn load_screen_shader(
    renderer: &mut Renderer,
    project: &OpenProject,
    path: &str,
) -> Result<ScreenShaderId, String> {
    let file = project
        .assets_dir
        .resolve(path)
        .map_err(|error| format!("/{path}: {error}"))?;
    let source = std::fs::read_to_string(&file).map_err(|error| format!("/{path}: {error}"))?;
    renderer
        .create_screen_shader(&source)
        .map_err(|error| format!("/{path}: {error}"))
}

/// Ключи GPU-текстур, путь которых совпал с изменением. Каждый ключ перечитывается с его ролью.
fn changed_texture_keys<'a>(
    keys: impl Iterator<Item = &'a EditorTextureKey>,
    changes: &AssetChanges,
) -> Vec<EditorTextureKey> {
    keys.filter(|(path, _, _)| key_matches_changes(changes, path))
        .cloned()
        .collect()
}

/// Вид декодирования для роли текстуры: normal map строит mip-цепочку в фоновом потоке.
fn image_kind(role: TextureRole) -> ImageKind {
    match role {
        TextureRole::Color => ImageKind::Texture,
        TextureRole::Normal => ImageKind::NormalTexture,
    }
}

/// GPU-текстура из декодированного изображения: normal map загружается из готовой цепочки.
fn create_editor_texture(
    renderer: &mut Renderer,
    image: &DecodedImage,
    color_space: TextureColorSpace,
    role: TextureRole,
) -> Result<TextureId, RenderError> {
    match image {
        DecodedImage::Texture(data) => renderer.create_texture_with_role(
            data.width,
            data.height,
            &data.rgba,
            color_space,
            role,
        ),
        DecodedImage::NormalTexture(chain) => renderer.create_texture_from_mip_chain(chain),
        DecodedImage::Hdr(_) => unreachable!("HDR не создаётся как текстура материала"),
    }
}

/// Запросы перечитывания без повторов: путь читается по разу на каждый вид декодирования, поэтому
/// путь, который используется и как Color, и как Normal, получает оба запроса.
fn texture_reload_requests(keys: &[EditorTextureKey]) -> Vec<(ImageKind, String)> {
    let mut requests = Vec::new();
    for (path, _, role) in keys {
        let request = (image_kind(*role), path.clone());
        if !requests.contains(&request) {
            requests.push(request);
        }
    }
    requests
}

fn foliage_matches_changes(
    dependencies: &std::collections::HashSet<String>,
    changes: &AssetChanges,
) -> bool {
    dependencies.iter().any(|path| {
        key_matches_changes(changes, path)
            || changes.directory_paths.iter().any(|directory| {
                VirtualPath::parse(path).is_ok_and(|path| path_is_parent(directory, &path))
            })
    })
}

fn key_matches_changes(changes: &AssetChanges, key: &str) -> bool {
    if changes.rescan {
        return true;
    }
    let Ok(key) = VirtualPath::parse(key) else {
        return false;
    };
    changes
        .paths
        .iter()
        .any(|changed| path_is_parent(changed, &key))
}

fn key_matches_model(changes: &AssetChanges, key: &str) -> bool {
    if changes.rescan {
        return true;
    }
    (!crate::assets_fs::is_tree(key) && key_matches_changes(changes, &format!("{key}.lod.toml")))
        || changes
            .model_paths()
            .any(|changed| same_virtual_path(changed.as_str(), key))
        || changes
            .directory_paths
            .iter()
            .any(|changed| VirtualPath::parse(key).is_ok_and(|key| path_is_parent(changed, &key)))
}

fn path_is_parent(changed: &VirtualPath, key: &VirtualPath) -> bool {
    key.as_str() == changed.as_str()
        || key
            .as_str()
            .strip_prefix(changed.as_str())
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn same_virtual_path(left: &str, right: &str) -> bool {
    matches!(
        (VirtualPath::parse(left), VirtualPath::parse(right)),
        (Ok(left), Ok(right)) if left == right
    )
}

pub(super) fn upload_model(
    renderer: &mut Renderer,
    model: &Model,
    normal_chains: &HashMap<usize, NormalMipChain>,
) -> Result<GpuModel, RenderError> {
    let mut textures_by_role = HashMap::new();
    let mut textures = Vec::new();
    let mut meshes = Vec::with_capacity(model.meshes.len());
    let mut materials = Vec::with_capacity(model.meshes.len());
    let upload = (|| {
        for (part, model_mesh) in model.meshes.iter().enumerate() {
            let base = &model_mesh.material;
            let material = Material {
                base_color: base.base_color,
                metallic: base.metallic,
                roughness: base.roughness,
                emissive: base.emissive,
                opacity: base.opacity,
                alpha_mode: model_alpha_mode(base.alpha_mode),
                base_color_texture: model_texture(
                    renderer,
                    model,
                    base.base_color_texture,
                    TextureColorSpace::Srgb,
                    TextureRole::Color,
                    &mut textures_by_role,
                    &mut textures,
                    normal_chains,
                )?,
                metallic_roughness_texture: model_texture(
                    renderer,
                    model,
                    base.metallic_roughness_texture,
                    TextureColorSpace::Linear,
                    TextureRole::Color,
                    &mut textures_by_role,
                    &mut textures,
                    normal_chains,
                )?,
                normal_texture: model_texture(
                    renderer,
                    model,
                    base.normal_texture,
                    TextureColorSpace::Linear,
                    TextureRole::Normal,
                    &mut textures_by_role,
                    &mut textures,
                    normal_chains,
                )?,
                emissive_texture: model_texture(
                    renderer,
                    model,
                    base.emissive_texture,
                    TextureColorSpace::Srgb,
                    TextureRole::Color,
                    &mut textures_by_role,
                    &mut textures,
                    normal_chains,
                )?,
                occlusion_texture: model_texture(
                    renderer,
                    model,
                    base.occlusion_texture,
                    TextureColorSpace::Linear,
                    TextureRole::Color,
                    &mut textures_by_role,
                    &mut textures,
                    normal_chains,
                )?,
                normal_scale: base.normal_scale,
                occlusion_strength: base.occlusion_strength,
                double_sided: base.double_sided,
                tree: model_tree_surface(base),
                ..Material::default()
            };
            let material_id = renderer.create_material(&material)?;
            materials.push(material_id);
            let mesh_id = create_scene_part(renderer, model, part, true)?;
            meshes.push((mesh_id, material, material_id));
        }
        Ok::<(), RenderError>(())
    })();
    if let Err(error) = upload {
        for (mesh, _, _) in meshes {
            let _ = renderer.destroy_mesh(mesh);
        }
        for material in materials {
            let _ = renderer.destroy_material(material);
        }
        for texture in textures {
            let _ = renderer.destroy_texture(texture);
        }
        return Err(error);
    }
    Ok(GpuModel {
        lod_thresholds: model.lods.iter().map(|lod| lod.screen_size).collect(),
        bounds: model.bounds(),
        meshes,
        textures,
        skinned_parts: engine_scene_render::character::ModelParts::new(model),
        joint_count: model
            .skeleton
            .as_ref()
            .map_or(0, |skeleton| skeleton.joints.len() as u32),
        skeleton: model.skeleton.clone(),
    })
}

#[allow(clippy::too_many_arguments)]
fn model_texture(
    renderer: &mut Renderer,
    model: &Model,
    index: Option<usize>,
    color_space: TextureColorSpace,
    role: TextureRole,
    cache: &mut HashMap<(usize, TextureColorSpace, TextureRole), TextureId>,
    owned: &mut Vec<TextureId>,
    normal_chains: &HashMap<usize, NormalMipChain>,
) -> Result<Option<TextureId>, RenderError> {
    let Some(index) = index else {
        return Ok(None);
    };
    if let Some(texture) = cache.get(&(index, color_space, role)) {
        return Ok(Some(*texture));
    }
    let data = model.textures.get(index).ok_or_else(|| {
        RenderError::InvalidMaterial(format!("Model texture index {index} is out of range"))
    })?;
    let chain = (role == TextureRole::Normal)
        .then(|| normal_chains.get(&index))
        .flatten();
    let texture = match chain {
        Some(chain) => renderer.create_texture_from_mip_chain(chain)?,
        None => renderer.create_texture_with_role(
            data.width,
            data.height,
            &data.rgba,
            color_space,
            role,
        )?,
    };
    cache.insert((index, color_space, role), texture);
    owned.push(texture);
    Ok(Some(texture))
}

fn resolve_material(
    mut base: Material,
    replacement_texture: Option<TextureId>,
    override_material: Option<&MaterialOverride>,
    metallic_roughness_texture: Option<TextureId>,
    normal_texture: Option<TextureId>,
    emissive_texture: Option<TextureId>,
    occlusion_texture: Option<TextureId>,
) -> Material {
    if let Some(texture) = replacement_texture {
        base.base_color_texture = Some(texture);
    }
    if let Some(override_material) = override_material {
        if let Some(color) = override_material.base_color {
            base.base_color = color;
        }
        if let Some(metallic) = override_material.metallic {
            base.metallic = metallic;
        }
        if let Some(roughness) = override_material.roughness {
            base.roughness = roughness;
        }
        if let Some(emissive) = override_material.emissive {
            base.emissive = emissive;
        }
        if let Some(opacity) = override_material.opacity {
            base.opacity = opacity;
        }
        if let Some(alpha_mode) = override_material.alpha_mode {
            base.alpha_mode = match alpha_mode {
                engine_scene::MaterialAlphaMode::Opaque => AlphaMode::Opaque,
                engine_scene::MaterialAlphaMode::Mask => AlphaMode::Mask {
                    cutoff: override_material.alpha_cutoff.unwrap_or(0.5),
                },
                engine_scene::MaterialAlphaMode::Blend => AlphaMode::Blend,
            };
        }
        if let Some(texture) = metallic_roughness_texture {
            base.metallic_roughness_texture = Some(texture);
        }
        if let Some(texture) = normal_texture {
            base.normal_texture = Some(texture);
        }
        if let Some(texture) = emissive_texture {
            base.emissive_texture = Some(texture);
        }
        if let Some(texture) = occlusion_texture {
            base.occlusion_texture = Some(texture);
        }
        if let Some(scale) = override_material.normal_scale {
            base.normal_scale = scale;
        }
        if let Some(strength) = override_material.occlusion_strength {
            base.occlusion_strength = strength;
        }
        if let Some(double_sided) = override_material.double_sided {
            base.double_sided = double_sided;
        }
    }
    base
}

fn error_material() -> Material {
    Material {
        base_color: [1.0, 0.0, 1.0],
        emissive: [0.08, 0.0, 0.08],
        roughness: 1.0,
        ..Material::default()
    }
}

fn decal_material(
    asset: &ResolvedMaterialAsset,
    textures: &HashMap<EditorTextureKey, Option<TextureId>>,
) -> Result<Option<engine_scene_render::DecalMaterial>, String> {
    let lit = asset.lit.as_ref().ok_or("expected built-in Lit")?;
    let texture = if let Some((path, _)) = &asset.textures[0] {
        let key = (
            path.as_str().to_owned(),
            TextureColorSpace::Srgb,
            TextureRole::Color,
        );
        match textures.get(&key) {
            Some(Some(id)) => Some(*id),
            Some(None) => return Err(format!("{}: texture unavailable", path.as_str())),
            None => return Ok(None),
        }
    } else {
        None
    };
    Ok(Some(engine_scene_render::DecalMaterial {
        base_color: lit.base_color,
        texture,
        texture_scale: asset.texture_scales[0],
    }))
}

fn resolved_asset_material(resolved: &ResolvedMaterialAsset, shader: Option<ShaderId>) -> Material {
    let mut material = Material {
        shader,
        user_values: resolved.uniforms,
        texture_scales: resolved.texture_scales,
        alpha_mode: match resolved.alpha.mode {
            MaterialAlphaMode::Opaque => AlphaMode::Opaque,
            MaterialAlphaMode::Mask => AlphaMode::Mask {
                cutoff: resolved.alpha.cutoff,
            },
            MaterialAlphaMode::Blend => AlphaMode::Blend,
        },
        double_sided: resolved.double_sided,
        ..Material::default()
    };
    if let Some(lit) = resolved.lit {
        material.base_color = lit.base_color;
        material.metallic = lit.metallic;
        material.roughness = lit.roughness;
        material.emissive = lit.emissive;
        material.opacity = lit.opacity;
        material.normal_scale = lit.normal_scale;
        material.occlusion_strength = lit.occlusion_strength;
        material.height_scale = lit.height_scale;
        material.wetness = lit.wetness;
        material.ripple_strength = lit.ripple_strength;
    }
    material
}

/// Роль текстуры слота шаблона: `Normal` только у `normal_texture` встроенного Lit.
pub(crate) fn slot_texture_role(schema: &engine_scene::ShaderSchema, slot: usize) -> TextureRole {
    let is_lit_normal = schema.builtin_lit
        && schema.properties.iter().any(|property| {
            property.property.kind == ShaderPropertyKind::Texture
                && property.slot == slot
                && property.property.name == "normal_texture"
        });
    if is_lit_normal {
        TextureRole::Normal
    } else {
        TextureRole::Color
    }
}

fn bind_asset_texture(
    material: &mut Material,
    schema: &engine_scene::ShaderSchema,
    slot: usize,
    texture_id: Option<TextureId>,
) {
    if schema.builtin_lit {
        if let Some(property) = schema.properties.iter().find(|property| {
            property.property.kind == ShaderPropertyKind::Texture && property.slot == slot
        }) {
            set_lit_texture(material, &property.property.name, texture_id);
        }
    } else if let Some(target) = material.user_textures.get_mut(slot) {
        *target = texture_id;
    }
}
fn set_lit_texture(material: &mut Material, name: &str, texture: Option<TextureId>) {
    if let Some(target) = lit_texture_field(material, name) {
        *target = texture;
    }
}

/// Поле материала renderer для текстурного слота встроенного Lit.
fn lit_texture_field<'a>(
    material: &'a mut Material,
    name: &str,
) -> Option<&'a mut Option<TextureId>> {
    Some(match name {
        "base_color_texture" => &mut material.base_color_texture,
        "metallic_roughness_texture" => &mut material.metallic_roughness_texture,
        "normal_texture" => &mut material.normal_texture,
        "emissive_texture" => &mut material.emissive_texture,
        "occlusion_texture" => &mut material.occlusion_texture,
        "roughness_texture" => &mut material.roughness_texture,
        "metallic_texture" => &mut material.metallic_texture,
        "height_texture" => &mut material.height_texture,
        _ => return None,
    })
}

/// Свет кадра. Сцена без directional light показывается светом renderer по умолчанию,
/// иначе объекты редактора выглядели бы плоско залитыми.
fn frame_light(light: &LightState, scene_has_light: bool) -> DirectionalLight {
    if !scene_has_light {
        return DirectionalLight::default();
    }
    DirectionalLight {
        direction: light.direction,
        color: light.color,
        ambient: light.ambient,
    }
}

/// Пути PNG частиц и проекторов мира: их текстуры запрашиваются как sRGB.
fn color_texture_paths(world: &World) -> impl Iterator<Item = &VirtualPath> {
    world.objects().iter().flat_map(|object| {
        let particles = object.particle_emitter.as_ref();
        let projector = object.projector.as_ref();
        [
            particles.and_then(|emitter| emitter.texture.as_ref()),
            projector.and_then(|projector| projector.image.as_ref()),
        ]
        .into_iter()
        .flatten()
    })
}

fn projector_images(
    world: &World,
    textures: &HashMap<EditorTextureKey, Option<TextureId>>,
    size: impl Fn(TextureId) -> Option<[u32; 2]>,
    video_size: impl Fn(u64) -> Option<[u32; 2]>,
) -> (ProjectorImages, HashMap<String, [u32; 2]>) {
    let mut images = ProjectorImages::new();
    let mut sizes = HashMap::new();
    for object in world.objects() {
        let Some(projector) = &object.projector else {
            continue;
        };
        if let Some(path) = &projector.video
            && let Some(size) = video_size(video_key(object.handle))
        {
            sizes.insert(path.as_str().to_owned(), size);
        }
        let Some(path) = &projector.image else {
            continue;
        };
        let key = (
            path.as_str().to_owned(),
            TextureColorSpace::Srgb,
            TextureRole::Color,
        );
        let Some(&Some(texture)) = textures.get(&key) else {
            continue;
        };
        images.insert(object.handle, texture);
        if let Some(size) = size(texture) {
            sizes.insert(key.0, size);
        }
    }
    (images, sizes)
}

pub(crate) fn render_local_lights(
    states: &[LocalLightState],
    images: &ProjectorImages,
) -> (Vec<LocalLight>, Vec<LocalLightShadow>) {
    let mut lights = Vec::with_capacity(states.len());
    let mut shadows = Vec::new();
    for (light_index, state) in states.iter().enumerate() {
        match *state {
            LocalLightState::Point {
                position,
                color,
                intensity,
                range,
                shadows: casts_shadow,
            } => {
                lights.push(LocalLight::Point {
                    position,
                    color_intensity: color.map(|component| {
                        (f64::from(component) * f64::from(intensity)).min(f64::from(f32::MAX))
                            as f32
                    }),
                    range,
                });
                if casts_shadow
                    && let Some(matrices) =
                        point_shadow_view_projections(Vec3::from_array(position), range)
                {
                    shadows.push(LocalLightShadow {
                        light_index,
                        matrices: LocalLightShadowMatrices::Point {
                            matrices: matrices.map(|matrix| matrix.to_cols_array_2d()),
                        },
                    });
                }
            }
            LocalLightState::Spot {
                position,
                direction,
                color,
                intensity,
                range,
                inner_angle_deg,
                outer_angle_deg,
                shadows: casts_shadow,
                projector,
            } => {
                lights.push(LocalLight::Spot {
                    position,
                    direction,
                    color_intensity: color.map(|component| {
                        (f64::from(component) * f64::from(intensity)).min(f64::from(f32::MAX))
                            as f32
                    }),
                    range,
                    cos_inner_angle: inner_angle_deg.to_radians().cos().max(0.0),
                    cos_outer_angle: outer_angle_deg.to_radians().cos().max(0.0),
                    projector: projector
                        .map(|state| engine_scene_render::spot_projector(state, images)),
                });
                if casts_shadow
                    && let Some(matrix) = spot_shadow_view_projection(
                        Vec3::from_array(position),
                        Vec3::from_array(direction),
                        inner_angle_deg,
                        outer_angle_deg,
                        range,
                    )
                {
                    shadows.push(LocalLightShadow {
                        light_index,
                        matrices: LocalLightShadowMatrices::Spot {
                            matrix: matrix.to_cols_array_2d(),
                        },
                    });
                }
            }
        }
    }
    (lights, shadows)
}

fn editor_environment_key(state: &EnvironmentState) -> EditorEnvironmentKey {
    if let Some(path) = &state.component.hdr {
        return EditorEnvironmentKey::Hdr(path.as_str().to_owned());
    }
    let sky = editor_procedural_sky(state).unwrap_or(ProceduralSky {
        zenith_color: [0.2, 0.35, 0.65],
        horizon_color: [0.65, 0.7, 0.75],
        ground_color: [0.12, 0.11, 0.1],
        sun_size_deg: 1.0,
        sun_intensity: 1.0,
        sun_direction: [0.0, 1.0, 0.0],
    });
    EditorEnvironmentKey::Procedural {
        colors_and_sun: [
            sky.zenith_color[0].to_bits(),
            sky.zenith_color[1].to_bits(),
            sky.zenith_color[2].to_bits(),
            sky.horizon_color[0].to_bits(),
            sky.horizon_color[1].to_bits(),
            sky.horizon_color[2].to_bits(),
            sky.ground_color[0].to_bits(),
            sky.ground_color[1].to_bits(),
            sky.ground_color[2].to_bits(),
            sky.sun_size_deg.to_bits(),
            sky.sun_intensity.to_bits(),
        ],
        sun_direction: sky
            .sun_direction
            .map(|value| (value * 4096.0).round() as i32),
    }
}

fn editor_procedural_sky(state: &EnvironmentState) -> Option<ProceduralSky> {
    let procedural = state.component.procedural?;
    let world_sun = state.sun_direction.unwrap_or([0.0, 1.0, 0.0]);
    let world_sun = Vec3::from_array(world_sun).normalize_or_zero();
    let rotation = Mat3::from_cols_array_2d(&state.rotation);
    let sun_direction = (rotation.transpose() * world_sun).normalize_or_zero();
    Some(ProceduralSky {
        zenith_color: procedural.zenith_color,
        horizon_color: procedural.horizon_color,
        ground_color: procedural.ground_color,
        sun_size_deg: procedural.sun_size_deg,
        sun_intensity: procedural.sun_intensity,
        sun_direction: sun_direction.to_array(),
    })
}

/// Шаг сетки — степень десяти по расстоянию камеры.
fn grid_scale(camera_distance: f32) -> f32 {
    10_f32.powf(camera_distance.max(1e-3).log10().floor())
}

// Перенос на целое число крупных ячеек сохраняет привязку линий к мировым координатам. Место
// центра считается в f64 от мирового нуля и только затем переводится в координаты вида.
fn grid_model(eye: WorldPoint, origin: ViewOrigin, distance: f32) -> Option<Mat4> {
    let (eye, origin) = (eye.to_meters(), origin.to_meters());
    // Даже ближайшая точка плоскости XZ уже за пределом видимости.
    if eye[1].abs() >= f64::from(GRID_FADE_END) {
        return None;
    }
    let step = grid_scale(distance);
    let period = 5.0 * 10_f64.powf(f64::from(step).log10().round());
    let center = std::array::from_fn(|axis| {
        let world = if axis == 1 {
            0.0
        } else {
            (eye[axis] / period).round() * period
        };
        (world - origin[axis]) as f32
    });
    Some(Mat4::from_translation(Vec3::from_array(center)) * Mat4::from_scale(Vec3::splat(step)))
}

fn grid_surface_source() -> SurfaceShaderSource {
    SurfaceShaderSource {
        lighting: SurfaceLighting::Unlit,
        properties: Vec::new(),
        code: format!("const float GRID_FADE_END = {GRID_FADE_END:.1};\n")
            + r#"
// Euclidean gradient keeps diagonal lines as wide as horizontal ones.
// Linear coverage distributes one pixel across the nearest samples.
vec2 grid_coverage(vec2 offset, vec2 units_per_pixel) {
    return clamp(1.0 - abs(offset) / units_per_pixel, 0.0, 1.0);
}

vec2 grid_pixel(vec2 p) {
    vec2 dx = dFdx(p);
    vec2 dy = dFdy(p);
    return max(sqrt(dx * dx + dy * dy), vec2(1e-7));
}

void surface(inout Surface s) {
    vec2 p = s.uv;
    vec2 pixel = grid_pixel(p);

    // One sample covers a larger area of the world at a grazing angle. Fade before
    // the neighbor lines become subpixel; axis lines also have limited footprints.
    vec2 minor = grid_coverage(p - round(p), pixel) * (1.0 - smoothstep(0.08, 0.20, pixel));
    vec2 major = grid_coverage(p - 5.0 * round(p / 5.0), pixel)
               * (1.0 - smoothstep(0.40, 1.0, pixel));
    // The eye is subtracted before interpolation: the derivatives do not lose precision far
    // from the world zero, and near an axis its own coordinate is small.
    vec3 relative = rve_camera_relative_position();
    vec2 axes = grid_coverage(relative.xz + frame.camera_position.xz, grid_pixel(relative.xz))
              * (1.0 - smoothstep(0.70, 1.60, pixel));
    float range = length(relative);
    float minor_alpha = max(minor.x, minor.y) * (1.0 - smoothstep(12.0, 42.0, range));
    float major_alpha = max(major.x, major.y) * (1.0 - smoothstep(28.0, 76.0, range));
    float axis = max(axes.x, axes.y) * (1.0 - smoothstep(42.0, GRID_FADE_END, range));
    float coverage = max(max(minor_alpha, major_alpha), axis);
    s.opacity = coverage;
    if (s.opacity == 0.0) {
        discard;
    }
    vec3 axis_color = axes.y > axes.x ? vec3(0.75, 0.2, 0.2) : vec3(0.2, 0.35, 0.8);
    vec3 grey = mix(vec3(0.2), vec3(0.32), major_alpha / coverage);
    s.albedo = mix(grey, axis_color, axis / coverage);
}
"#,
    }
}

/// UV в единицах шага сетки, начало в центре плоскости.
fn grid_mesh() -> ([Vertex; 4], [u32; 6]) {
    let e = GRID_HALF_CELLS;
    let vertices = [[-e, -e], [e, -e], [e, e], [-e, e]].map(|[x, z]| Vertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [x, z],
        color: [1.0; 3],
        tangent: [0.0; 4],
    });
    (vertices, [0, 2, 1, 0, 3, 2])
}

/// Переводит постобработку камеры в настройки renderer. Scene-вид редактора не выполняет DoF и
/// motion blur: эти эффекты мешают редактированию, остальные эффекты совпадают с Game-видом.
fn render_post_process(
    post: &PostProcessSettings,
    lut: Option<ColorLutId>,
    scene_view: bool,
) -> PostProcess {
    let exposure = if post.exposure.enabled {
        Exposure {
            mode: match post.exposure.mode {
                engine_scene::ExposureMode::Manual => engine_render::ExposureMode::Manual,
                engine_scene::ExposureMode::Auto => engine_render::ExposureMode::Auto,
            },
            ev: post.exposure.ev,
            min_ev: post.exposure.min_ev,
            max_ev: post.exposure.max_ev,
            speed_up: post.exposure.speed_up,
            speed_down: post.exposure.speed_down,
            low_percent: post.exposure.low_percent,
            high_percent: post.exposure.high_percent,
        }
    } else {
        Exposure::default()
    };
    let tonemapper = match (post.tonemapping.enabled, post.tonemapping.tonemapper) {
        (false, _) | (true, Tonemapper::None) => RenderTonemapper::None,
        (true, Tonemapper::Aces) => RenderTonemapper::Aces,
        (true, Tonemapper::Neutral) => RenderTonemapper::Neutral,
    };
    let quality = match post.ambient_occlusion.quality {
        engine_scene::AmbientOcclusionQuality::Low => engine_render::AmbientOcclusionQuality::Low,
        engine_scene::AmbientOcclusionQuality::Medium => {
            engine_render::AmbientOcclusionQuality::Medium
        }
        engine_scene::AmbientOcclusionQuality::High => engine_render::AmbientOcclusionQuality::High,
    };
    let bloom = post.bloom;
    let ao = post.ambient_occlusion;
    let grading = &post.color_grading;
    let vignette = post.vignette;
    let aberration = post.chromatic_aberration;
    let grain = post.film_grain;
    let dof = post.depth_of_field;
    let motion = post.motion_blur;
    PostProcess {
        exposure,
        tonemapper,
        bloom: engine_render::Bloom {
            enabled: bloom.enabled,
            intensity: bloom.intensity,
            threshold: bloom.threshold,
            knee: bloom.knee,
            scatter: bloom.scatter,
            tint: bloom.tint,
        },
        ambient_occlusion: engine_render::AmbientOcclusion {
            enabled: ao.enabled,
            radius: ao.radius,
            intensity: ao.intensity,
            falloff: ao.falloff,
            quality,
        },
        color_grading: engine_render::ColorGrading {
            enabled: grading.enabled,
            temperature: grading.temperature,
            tint: grading.tint,
            contrast: grading.contrast,
            saturation: grading.saturation,
            lift: grading.lift,
            gamma: grading.gamma,
            gain: grading.gain,
            lut,
            lut_intensity: grading.lut_intensity,
        },
        vignette: engine_render::Vignette {
            enabled: vignette.enabled,
            intensity: vignette.intensity,
            smoothness: vignette.smoothness,
            roundness: vignette.roundness,
            color: vignette.color,
        },
        chromatic_aberration: engine_render::ChromaticAberration {
            enabled: aberration.enabled,
            intensity: aberration.intensity,
        },
        film_grain: engine_render::FilmGrain {
            enabled: grain.enabled,
            intensity: grain.intensity,
            response: grain.response,
        },
        depth_of_field: engine_render::DepthOfField {
            enabled: dof.enabled && !scene_view,
            focus_distance: dof.focus_distance,
            aperture: dof.aperture,
            focal_length_mm: dof.focal_length_mm,
            max_blur_px: dof.max_blur_px,
        },
        ssr: engine_scene_render::ssr(post.ssr),
        motion_blur: engine_render::MotionBlur {
            enabled: motion.enabled && !scene_view,
            shutter_angle_deg: motion.shutter_angle_deg,
            samples: motion.samples,
            max_blur_px: motion.max_blur_px,
        },
    }
}

/// Пересоздавать ли шейдер при hot-reload: нужна ревизия, которая ещё не загружена и не падала.
/// Провалившаяся ревизия не повторяется, пока файл не изменится; прежний шейдер остаётся активным.
fn surface_shader_rebuild_needed(
    loaded_revision: Option<u64>,
    failed: &HashSet<(String, u64)>,
    path: &str,
    revision: u64,
) -> bool {
    loaded_revision != Some(revision) && !failed.contains(&(path.to_owned(), revision))
}

/// Материалы из `active`, которые ссылаются на `shader_path`; при смене шейдера их надо пересоздать.
fn materials_using_shader(
    active: &HashSet<String>,
    shader_of: impl Fn(&str) -> Option<String>,
    shader_path: &str,
) -> Vec<String> {
    let mut paths = active
        .iter()
        .filter(|material| shader_of(material).as_deref() == Some(shader_path))
        .cloned()
        .collect::<Vec<_>>();
    paths.sort();
    paths
}

fn active_material_paths(world: &World, preview_asset: Option<&str>) -> HashSet<String> {
    let mut paths = world
        .objects()
        .iter()
        .filter_map(|object| object.mesh_renderer.as_ref())
        .flat_map(|mesh| mesh.materials.iter().flatten())
        .map(|path| path.as_str().to_owned())
        .collect::<HashSet<_>>();
    paths.extend(
        world
            .objects()
            .iter()
            .filter_map(|o| o.decal.as_ref())
            .map(|d| d.material.as_str().to_owned()),
    );
    // Все объявленные `.rvemat` готовятся, а не только слоты: скрипт назначает их через set_material.
    paths.extend(
        world
            .asset_paths()
            .iter()
            .filter(|path| path.as_str().to_ascii_lowercase().ends_with(".rvemat"))
            .map(|path| path.as_str().to_owned()),
    );
    paths.extend(
        world
            .objects()
            .iter()
            .filter_map(|object| world.mesh_material_path(object.handle))
            .map(|path| path.as_str().to_owned()),
    );
    if let Some(path) = preview_asset
        && path.to_ascii_lowercase().ends_with(".rvemat")
    {
        paths.insert(path.to_owned());
    }
    paths
}

/// Шейдеры без ссылок из материалов. Шейдер превью исключается: его материал создаётся позже
/// в том же кадре, и уничтожение заставило бы компилировать шейдер заново.
fn unused_surface_shaders<T: Copy + Eq + Hash>(
    loaded: impl IntoIterator<Item = (String, T)>,
    referenced: &HashSet<T>,
    preview_shader_path: Option<&str>,
) -> Vec<(String, T)> {
    loaded
        .into_iter()
        .filter(|(path, id)| !referenced.contains(id) && Some(path.as_str()) != preview_shader_path)
        .collect()
}

/// Забирает ожидающие роли пути, которые читает вид декодирования `role`. Роли другого вида
/// остаются в очереди: их результат придёт отдельно. Пустая запись пути удаляется.
fn take_wants_for_role(
    texture_wants: &mut HashMap<String, HashSet<(TextureColorSpace, TextureRole)>>,
    path: &str,
    role: TextureRole,
) -> Vec<(TextureColorSpace, TextureRole)> {
    let Some(wants) = texture_wants.remove(path) else {
        return Vec::new();
    };
    let (taken, kept): (HashSet<_>, HashSet<_>) = wants
        .into_iter()
        .partition(|(_, want_role)| *want_role == role);
    if !kept.is_empty() {
        texture_wants.insert(path.to_owned(), kept);
    }
    taken.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_files::VirtualPath;

    #[test]
    fn ssr_maps_all_camera_parameters() {
        let post = engine_scene::PostProcessSettings {
            ssr: engine_scene::SsrSettings {
                enabled: true,
                max_distance: 17.,
                thickness: 0.03,
                max_steps: 31,
                roughness_cutoff: 0.42,
            },
            ..Default::default()
        };
        for scene in [false, true] {
            let mapped = render_post_process(&post, None, scene);
            assert_eq!(
                mapped.ssr,
                engine_render::Ssr {
                    enabled: true,
                    max_distance: 17.,
                    thickness: 0.03,
                    max_steps: 31,
                    roughness_cutoff: 0.42
                }
            );
        }
    }

    #[test]
    fn foliage_reload_only_invalidates_dependent_terrains() {
        let grass = ["textures/grass.png".to_owned()].into_iter().collect();
        let trees = [
            "materials/tree.rvemat".to_owned(),
            "textures/tree.png".to_owned(),
        ]
        .into_iter()
        .collect();
        let empty = Default::default();
        for path in ["textures/unrelated.png", "materials/unrelated.rvemat"] {
            let changes = AssetChanges {
                paths: [VirtualPath::parse(path).unwrap()].into_iter().collect(),
                ..Default::default()
            };
            for dependencies in [&grass, &trees, &empty] {
                assert!(!foliage_matches_changes(dependencies, &changes));
            }
        }
        for changes in [
            AssetChanges {
                paths: [VirtualPath::parse("textures/grass.png").unwrap()]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            AssetChanges {
                directory_paths: [VirtualPath::parse("textures").unwrap()]
                    .into_iter()
                    .collect(),
                ..Default::default()
            },
            AssetChanges {
                rescan: true,
                ..Default::default()
            },
        ] {
            assert!(foliage_matches_changes(&grass, &changes));
            assert!(!foliage_matches_changes(&empty, &changes));
        }
        let changes = AssetChanges {
            paths: [VirtualPath::parse("textures/grass.png").unwrap()]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        assert!(!foliage_matches_changes(&trees, &changes));
    }

    #[test]
    fn foliage_load_failure_warns_once_and_skips_only_the_bad_type() {
        let project = OpenProject::open(std::path::Path::new(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../examples/demo-game"
        )))
        .unwrap();
        let mut log = ConsoleLog::default();
        let mut ty = engine_terrain::TerrainFoliageType::new(0, "Grass");
        ty.kind = Some(engine_terrain::TerrainFoliageKind::Card);
        ty.texture = Some("/missing-foliage.png".into());
        assert!(
            prepare_foliage_type(
                &project,
                &Default::default(),
                "ground.rveterrain",
                &ty,
                &mut log,
                &mut Default::default()
            )
            .is_none()
        );
        assert_eq!(log.entries().count(), 1);
        assert_eq!(
            log.entries().next().unwrap().level,
            crate::console::LogLevel::Warn
        );
        assert!(
            log.entries()
                .next()
                .unwrap()
                .message
                .contains("foliage type 0")
        );
        ty.id = 1;
        ty.texture = Some("/textures/shared.png".into());
        let loaded = prepare_foliage_type(
            &project,
            &Default::default(),
            "ground.rveterrain",
            &ty,
            &mut log,
            &mut Default::default(),
        )
        .unwrap();
        assert!(loaded.textures.contains_key("textures/shared.png"));
        assert_eq!(log.entries().count(), 1);
    }

    #[test]
    fn foliage_trees_load_and_reload_with_their_textures() {
        let root = std::env::temp_dir().join(format!("rve-foliage-tree-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Assets/trees")).unwrap();
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../examples/demo-game/project.rveproject"
            ),
            root.join("project.rveproject"),
        )
        .unwrap();
        std::fs::write(
            root.join("Assets/trees/oak.rvetree"),
            "version = 1\nstyle = 'ps1'\n[leaves]\ntexture = '/trees/leaf.png'",
        )
        .unwrap();
        let project = OpenProject::open(&root).unwrap();
        let mut ty = engine_terrain::TerrainFoliageType::new(0, "Oak");
        ty.kind = Some(engine_terrain::TerrainFoliageKind::Mesh);
        ty.model = Some("/trees/oak.rvetree".into());
        let mut log = ConsoleLog::default();
        let mut load = || {
            let mut dependencies = Default::default();
            let assets = prepare_foliage_type(
                &project,
                &Default::default(),
                "a.rveterrain",
                &ty,
                &mut log,
                &mut dependencies,
            );
            (assets, dependencies)
        };
        let changed = |path| AssetChanges {
            paths: [VirtualPath::parse(path).unwrap()].into_iter().collect(),
            ..Default::default()
        };
        // Without its PNG the type is skipped, but still waits for the file.
        let (assets, dependencies) = load();
        assert!(assets.is_none());
        assert!(foliage_matches_changes(
            &dependencies,
            &changed("trees/leaf.png")
        ));
        std::fs::copy(
            concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../examples/demo-game/Assets/textures/shared.png"
            ),
            root.join("Assets/trees/leaf.png"),
        )
        .unwrap();
        let (assets, dependencies) = load();
        let model = &assets.unwrap().models["trees/oak.rvetree"];
        assert!(model.meshes.iter().all(|mesh| mesh.tree.is_some()));
        for path in ["trees/oak.rvetree", "trees/leaf.png"] {
            assert!(foliage_matches_changes(&dependencies, &changed(path)));
        }
        assert!(!foliage_matches_changes(
            &dependencies,
            &changed("trees/pine.rvetree")
        ));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn scene_drag_uses_the_real_asset_only_for_the_hit_object_and_part() {
        let drag = SceneMaterialDrag {
            path: VirtualPath::parse("/materials/red.rvemat").unwrap(),
            object: "A".to_owned(),
            part: 2,
        };
        assert_eq!(
            drag_material_for_part(Some(&drag), "A", 2),
            Some(&drag.path)
        );
        assert_eq!(drag_material_for_part(Some(&drag), "B", 2), None);
        assert_eq!(drag_material_for_part(Some(&drag), "A", 0), None);
        assert_eq!(drag_material_for_part(None, "A", 2), None);
    }

    #[test]
    fn every_builtin_lit_texture_slot_has_its_own_renderer_material_field() {
        let lit = engine_scene::ShaderSchema::lit();
        let mut material = Material::default();
        let mut fields = std::collections::HashSet::new();
        for layout in lit
            .properties
            .iter()
            .filter(|layout| layout.property.kind == ShaderPropertyKind::Texture)
        {
            let field = lit_texture_field(&mut material, &layout.property.name)
                .unwrap_or_else(|| panic!("{} не попадает в материал", layout.property.name));
            assert!(
                fields.insert(field as *const Option<TextureId>),
                "{} делит поле с другим слотом",
                layout.property.name
            );
        }
        assert_eq!(fields.len(), 8);
    }
    use engine_scene::{
        EnvironmentComponent, LodLevel, PrefabTemplate, ProceduralSkyComponent, SpawnOptions,
    };

    fn fake_texture(value: usize) -> TextureId {
        // SAFETY: TextureId — обёртка над одним usize; любое значение допустимо для теста.
        unsafe { std::mem::transmute(value) }
    }

    fn fake_lut(value: usize) -> ColorLutId {
        // SAFETY: ColorLutId — обёртка над одним usize; любое значение допустимо для теста.
        unsafe { std::mem::transmute(value) }
    }

    #[test]
    fn take_wants_for_role_returns_only_that_role_and_keeps_the_other() {
        let mut wants = HashMap::from([(
            "tex.png".to_owned(),
            HashSet::from([
                (TextureColorSpace::Linear, TextureRole::Normal),
                (TextureColorSpace::Srgb, TextureRole::Color),
            ]),
        )]);
        let taken = take_wants_for_role(&mut wants, "tex.png", TextureRole::Normal);
        assert_eq!(taken, [(TextureColorSpace::Linear, TextureRole::Normal)]);
        assert_eq!(
            wants["tex.png"],
            HashSet::from([(TextureColorSpace::Srgb, TextureRole::Color)])
        );
    }

    #[test]
    fn take_wants_for_role_removes_the_path_once_its_last_role_is_taken() {
        let mut wants = HashMap::from([(
            "tex.png".to_owned(),
            HashSet::from([(TextureColorSpace::Srgb, TextureRole::Color)]),
        )]);
        let taken = take_wants_for_role(&mut wants, "tex.png", TextureRole::Color);
        assert_eq!(taken, [(TextureColorSpace::Srgb, TextureRole::Color)]);
        assert!(!wants.contains_key("tex.png"));
        assert!(take_wants_for_role(&mut wants, "tex.png", TextureRole::Color).is_empty());
    }

    #[test]
    fn color_lut_is_found_by_canonical_path_and_mapped_in_both_views() {
        let luts = HashMap::from([
            ("luts/film.cube".to_owned(), Some(fake_lut(3))),
            ("luts/broken.cube".to_owned(), None),
        ]);
        let mut post = PostProcessSettings::default();
        assert_eq!(cached_color_lut(&luts, &post), None);
        post.color_grading.lut = Some("/luts/film.cube".to_owned());
        assert_eq!(cached_color_lut(&luts, &post), Some(fake_lut(3)));
        post.color_grading.lut = Some("luts/film.cube".to_owned());
        assert_eq!(cached_color_lut(&luts, &post), Some(fake_lut(3)));
        post.color_grading.lut = Some("/luts/broken.cube".to_owned());
        assert_eq!(cached_color_lut(&luts, &post), None, "LUT с ошибкой");

        post.color_grading.lut_intensity = 0.3;
        for scene_view in [false, true] {
            let mapped = render_post_process(&post, Some(fake_lut(3)), scene_view);
            assert_eq!(mapped.color_grading.lut, Some(fake_lut(3)));
            assert_eq!(mapped.color_grading.lut_intensity, 0.3);
        }
    }

    #[test]
    fn hot_reload_rebuilds_only_new_revisions_that_have_not_failed() {
        let path = "/s.rveshader";
        let mut failed = HashSet::new();
        let needed = |loaded, failed: &HashSet<(String, u64)>, path, revision| {
            surface_shader_rebuild_needed(loaded, failed, path, revision)
        };
        assert!(!needed(Some(4), &failed, path, 4));
        assert!(needed(Some(4), &failed, path, 5));
        assert!(needed(None, &failed, path, 1));
        failed.insert((path.to_owned(), 5));
        assert!(!needed(Some(4), &failed, path, 5));
        assert!(needed(Some(4), &failed, path, 6));
        assert!(needed(Some(4), &failed, "/other.rveshader", 5));
    }

    #[test]
    fn shader_change_selects_only_its_dependent_materials_in_order() {
        let active: HashSet<String> = ["/m/b.rvemat", "/m/a.rvemat", "/m/lit.rvemat"]
            .map(str::to_owned)
            .into_iter()
            .collect();
        let shader_of = |material: &str| match material {
            "/m/a.rvemat" | "/m/b.rvemat" => Some("/s/water.rveshader".to_owned()),
            _ => None,
        };
        assert_eq!(
            materials_using_shader(&active, shader_of, "/s/water.rveshader"),
            ["/m/a.rvemat", "/m/b.rvemat"]
        );
        assert!(materials_using_shader(&active, shader_of, "/s/other.rveshader").is_empty());
    }

    #[test]
    fn unreferenced_shader_is_retired_unless_it_backs_the_preview() {
        let loaded = vec![
            ("/s/unused.rveshader".to_owned(), 1_usize),
            ("/s/preview.rveshader".to_owned(), 2),
            ("/s/used.rveshader".to_owned(), 3),
        ];
        let referenced = HashSet::from([3_usize]);
        let retired = unused_surface_shaders(loaded, &referenced, Some("/s/preview.rveshader"));
        assert_eq!(retired, [("/s/unused.rveshader".to_owned(), 1)]);
    }

    #[test]
    fn decal_texture_loading_and_failure_never_become_solid_color() {
        let mut textures = HashMap::new();
        let mut resolved = MaterialAsset::default().resolve_decal().unwrap();
        assert!(
            decal_material(&resolved, &textures)
                .unwrap()
                .unwrap()
                .texture
                .is_none()
        );
        let path = VirtualPath::parse("stamp.png").unwrap();
        resolved.textures[0] = Some((path, ShaderColorSpace::Srgb));
        assert!(decal_material(&resolved, &textures).unwrap().is_none());
        textures.insert(
            (
                "stamp.png".to_owned(),
                TextureColorSpace::Srgb,
                TextureRole::Color,
            ),
            None,
        );
        assert!(decal_material(&resolved, &textures).is_err());
    }

    #[test]
    fn spawned_decal_only_prefab_is_active_for_play_rendering() {
        let document = engine_scene::SceneDocument::parse(
            "materials.rvescene",
            "[[objects]]\nid='camera'\n[objects.camera]\n",
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let prefab = PrefabTemplate::load(&VirtualPath::parse("stamp.rveprefab").unwrap(), &mut |_| {
            Ok("[[assets]]\npath='/stamp.rvemat'\n[[objects]]\nid='stamp'\n[objects.decal]\nsize=[1,1,1]\nmaterial='/stamp.rvemat'".to_owned())
        }).unwrap();
        world
            .spawn(
                vec![world.reserve_object()],
                &prefab,
                SpawnOptions::default(),
            )
            .unwrap();
        assert!(active_material_paths(&world, None).contains("stamp.rvemat"));
        assert_eq!(world.build_frame().0.decals.len(), 1);
    }

    #[test]
    fn spawned_prefab_material_is_active_for_play_rendering() {
        let document = engine_scene::SceneDocument::parse(
            "materials.rvescene",
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n",
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let prefab_path = VirtualPath::parse("prefabs/crate.rveprefab").unwrap();
        let prefab = PrefabTemplate::load(&prefab_path, &mut |_| {
            Ok("[[assets]]\npath = \"/models/crate.fbx\"\n[[assets]]\npath = \"/materials/gold.rvemat\"\n[[objects]]\nid = \"crate\"\n[objects.mesh_renderer]\nmodel = \"/models/crate.fbx\"\n".to_owned())
        })
        .unwrap();
        let handles = world
            .spawn(
                vec![world.reserve_object()],
                &prefab,
                SpawnOptions::default(),
            )
            .unwrap();
        let material = VirtualPath::parse("/materials/gold.rvemat").unwrap();
        world.set_mesh_material_path(handles[0], material).unwrap();

        assert!(active_material_paths(&world, None).contains("materials/gold.rvemat"));
    }

    fn camera() -> Camera {
        Camera {
            position: Vec3::new(0.0, 0.0, 5.0),
            target: Vec3::ZERO,
            up: Vec3::Y,
            fov_narrow: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far: 100.0,
        }
    }

    #[test]
    fn cache_update_preserves_old_values_on_error_and_returns_replaced_values() {
        let (current, old, error) = cache_update(Some(1), Err("broken".to_owned()));
        assert_eq!(current, Some(1));
        assert_eq!(old, None);
        assert_eq!(error.as_deref(), Some("broken"));

        let (current, old, error) = cache_update(None::<i32>, Err("missing".to_owned()));
        assert_eq!(current, None);
        assert_eq!(old, None);
        assert_eq!(error.as_deref(), Some("missing"));

        let (current, old, error) = cache_update(Some(1), Ok(2));
        assert_eq!(current, Some(2));
        assert_eq!(old, Some(1));
        assert_eq!(error, None);
    }

    #[test]
    fn resource_validation_errors_are_distinguished_from_fatal_errors() {
        assert!(is_resource_error(&RenderError::InvalidTexture(
            "bad".to_owned()
        )));
        assert!(is_resource_error(&RenderError::InvalidMesh("bad")));
        assert!(is_resource_error(&RenderError::InvalidMaterial(
            "bad".to_owned()
        )));
        assert!(is_resource_error(&RenderError::InvalidEnvironment(
            "bad".to_owned()
        )));
        assert!(!is_resource_error(&RenderError::InvalidConfig("bad")));
    }

    #[test]
    fn sidecar_change_retries_only_its_model_even_when_missing_or_pending() {
        let models = HashMap::from([
            ("models/a.fbx".to_owned(), None),
            ("models/b.fbx".to_owned(), Some(())),
        ]);
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("/models/a.fbx.lod.toml").unwrap()]),
            ..AssetChanges::default()
        };
        let plan = model_reload_plan(
            &changes,
            &models,
            &HashMap::new(),
            &HashSet::new(),
            &["models/a.fbx".to_owned()],
        );
        let expected = HashSet::from(["models/a.fbx".to_owned()]);
        assert_eq!(plan.cached, expected);
        assert_eq!(plan.pending, expected);
    }

    #[test]
    fn changed_png_selects_only_models_that_use_it_and_normalizes_slashes() {
        let models = HashMap::from([
            ("/models/a.fbx".to_owned(), Some(())),
            ("models/b.fbx".to_owned(), Some(())),
        ]);
        let dependencies = HashMap::from([
            (
                "models/a.fbx".to_owned(),
                vec![VirtualPath::parse("/textures/a.png").unwrap()],
            ),
            (
                "/models/b.fbx".to_owned(),
                vec![VirtualPath::parse("textures/b.png").unwrap()],
            ),
        ]);
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("textures/a.png").unwrap()]),
            ..AssetChanges::default()
        };
        let plan = model_reload_plan(&changes, &models, &dependencies, &HashSet::new(), &[]);
        assert_eq!(plan.cached, HashSet::from(["/models/a.fbx".to_owned()]));

        let fbx_change = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("models/a.fbx").unwrap()]),
            ..AssetChanges::default()
        };
        let plan = model_reload_plan(&fbx_change, &models, &dependencies, &HashSet::new(), &[]);
        assert_eq!(plan.cached, HashSet::from(["/models/a.fbx".to_owned()]));
    }

    #[test]
    fn changed_gltf_buffer_reloads_its_model_and_models_that_failed_to_load() {
        let models = HashMap::from([
            ("models/a.gltf".to_owned(), Some(())),
            ("models/b.gltf".to_owned(), Some(())),
            ("models/failed.gltf".to_owned(), None),
        ]);
        let dependencies = HashMap::from([
            (
                "models/a.gltf".to_owned(),
                vec![VirtualPath::parse("models/a.bin").unwrap()],
            ),
            (
                "models/b.gltf".to_owned(),
                vec![VirtualPath::parse("models/b.bin").unwrap()],
            ),
        ]);
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("models/a.bin").unwrap()]),
            ..AssetChanges::default()
        };
        let pending = ["models/loading.gltf".to_owned()];
        let plan = model_reload_plan(&changes, &models, &dependencies, &HashSet::new(), &pending);
        assert_eq!(
            plan.cached,
            HashSet::from(["models/a.gltf".to_owned(), "models/failed.gltf".to_owned()])
        );
        assert_eq!(plan.pending, HashSet::from(pending));
    }

    #[test]
    fn hot_reload_rereads_every_slot_version_of_a_png_with_its_role() {
        // Одна PNG в metallic-roughness и normal слотах .rvemat: два ключа с разными ролями.
        let keys = [
            (
                "/textures/a.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Color,
            ),
            (
                "/textures/a.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Normal,
            ),
            (
                "/textures/b.png".to_owned(),
                TextureColorSpace::Srgb,
                TextureRole::Color,
            ),
        ];
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("textures/a.png").unwrap()]),
            ..AssetChanges::default()
        };
        let changed = changed_texture_keys(keys.iter(), &changes);
        assert_eq!(changed.len(), 2);
        assert!(changed.contains(&keys[0]));
        assert!(
            changed.contains(&keys[1]),
            "normal-версия перечитывается с ролью Normal"
        );
        assert!(!changed.contains(&keys[2]));
    }

    #[test]
    fn hot_reload_decodes_a_png_once_per_kind_so_both_roles_get_results() {
        let keys = [
            (
                "/textures/a.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Color,
            ),
            (
                "/textures/a.png".to_owned(),
                TextureColorSpace::Linear,
                TextureRole::Normal,
            ),
            (
                "/textures/b.png".to_owned(),
                TextureColorSpace::Srgb,
                TextureRole::Color,
            ),
        ];
        assert_eq!(
            texture_reload_requests(&keys),
            vec![
                (ImageKind::Texture, "/textures/a.png".to_owned()),
                (ImageKind::NormalTexture, "/textures/a.png".to_owned()),
                (ImageKind::Texture, "/textures/b.png".to_owned()),
            ],
            "путь в обеих ролях перечитывается по одному разу на каждый вид"
        );
    }

    fn lit_texture_slot(name: &str) -> usize {
        engine_scene::ShaderSchema::lit()
            .properties
            .iter()
            .find(|layout| layout.property.name == name)
            .map(|layout| layout.slot)
            .expect("встроенный Lit имеет текстурный слот с этим именем")
    }

    #[test]
    fn slot_texture_role_is_normal_only_for_builtin_lit_normal_texture() {
        let lit = engine_scene::ShaderSchema::lit();
        assert_eq!(
            slot_texture_role(&lit, lit_texture_slot("normal_texture")),
            TextureRole::Normal
        );
        assert_eq!(
            slot_texture_role(&lit, lit_texture_slot("metallic_roughness_texture")),
            TextureRole::Color
        );
    }

    #[test]
    fn lit_height_is_a_linear_color_role_and_preview_uses_the_saved_scale() {
        let asset = engine_scene::MaterialAsset::parse(
            "wall.rvemat",
            "[properties]\nheight_texture='/textures/wall_disp_4k.png'\nheight_scale=0.075\nwetness=0.375\nripple_strength=0.625\n",
        )
        .unwrap();
        let schema = engine_scene::ShaderSchema::lit();
        let resolved = asset.resolve(&schema);
        let slot = lit_texture_slot("height_texture");
        assert_eq!(slot_texture_role(&schema, slot), TextureRole::Color);
        assert_eq!(
            resolved.textures[slot].as_ref().unwrap().1,
            engine_scene::ShaderColorSpace::Linear
        );
        let preview = resolved_asset_material(&resolved, None);
        assert_eq!(preview.height_scale, 0.075);
        assert_eq!(preview.wetness, 0.375);
        assert_eq!(preview.ripple_strength, 0.625);
    }

    #[test]
    fn slot_texture_role_keeps_custom_shader_normal_slot_as_color() {
        let custom = engine_scene::ShaderSchema {
            lighting: engine_scene::ShaderLighting::Lit,
            builtin_lit: false,
            properties: vec![engine_scene::ShaderPropertyLayout {
                property: engine_scene::ShaderProperty {
                    name: "normal_texture".to_owned(),
                    label: "normal_texture".to_owned(),
                    kind: ShaderPropertyKind::Texture,
                    default: engine_scene::ShaderPropertyDefault::Texture(None),
                    min: None,
                    max: None,
                    color_space: None,
                    fallback: None,
                },
                slot: 0,
            }],
        };
        assert_eq!(slot_texture_role(&custom, 0), TextureRole::Color);
    }

    #[test]
    fn arbitrary_buffer_creation_retries_only_unresolved_gltf_and_known_dependents() {
        let models = HashMap::from([
            ("missing.gltf".to_owned(), None),
            ("reload.GLB".to_owned(), Some(())),
            ("other.gltf".to_owned(), Some(())),
            ("owner.glb".to_owned(), Some(())),
            ("missing.fbx".to_owned(), None),
        ]);
        let failed = HashSet::from(["reload.GLB".to_owned()]);
        let pending = ["loading.glb".to_owned(), "loading.fbx".to_owned()];
        for file in ["buffers/mesh.dat", "buffers/mesh"] {
            let buffer = VirtualPath::parse(file).unwrap();
            let dependencies = HashMap::from([
                ("owner.glb".to_owned(), vec![buffer.clone()]),
                (
                    "other.gltf".to_owned(),
                    vec![VirtualPath::parse("other.dat").unwrap()],
                ),
                (
                    "reload.GLB".to_owned(),
                    vec![VirtualPath::parse("old.bin").unwrap()],
                ),
            ]);
            let changes = AssetChanges {
                paths: HashSet::from([buffer]),
                tree_changed: true,
                ..AssetChanges::default()
            };
            let plan = model_reload_plan(&changes, &models, &dependencies, &failed, &pending);
            assert_eq!(
                plan.cached,
                HashSet::from([
                    "missing.gltf".to_owned(),
                    "reload.GLB".to_owned(),
                    "owner.glb".to_owned()
                ])
            );
            assert_eq!(plan.pending, HashSet::from(["loading.glb".to_owned()]));
        }
    }

    #[test]
    fn png_or_directory_change_retries_failed_models_and_stales_pending_models() {
        let models = HashMap::from([("models/missing.fbx".to_owned(), None::<()>)]);
        let dependencies = HashMap::new();
        let pending = vec!["models/pending.fbx".to_owned()];
        let png_change = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("textures/new.png").unwrap()]),
            ..AssetChanges::default()
        };
        let plan = model_reload_plan(
            &png_change,
            &models,
            &dependencies,
            &HashSet::new(),
            &pending,
        );
        assert_eq!(
            plan.cached,
            HashSet::from(["models/missing.fbx".to_owned()])
        );
        assert_eq!(
            plan.pending,
            HashSet::from(["models/pending.fbx".to_owned()])
        );

        let folder_change = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("textures").unwrap()]),
            directory_paths: HashSet::from([VirtualPath::parse("textures").unwrap()]),
            ..AssetChanges::default()
        };
        let plan = model_reload_plan(
            &folder_change,
            &models,
            &dependencies,
            &HashSet::new(),
            &pending,
        );
        assert_eq!(
            plan.cached,
            HashSet::from(["models/missing.fbx".to_owned()])
        );
        assert_eq!(
            plan.pending,
            HashSet::from(["models/pending.fbx".to_owned()])
        );
    }

    #[test]
    fn png_change_retries_a_model_with_a_failed_reload() {
        let models = HashMap::from([("models/ship.fbx".to_owned(), Some(()))]);
        let dependencies = HashMap::new();
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("textures/b.png").unwrap()]),
            ..AssetChanges::default()
        };
        let failed_reloads = HashSet::from(["models/ship.fbx".to_owned()]);

        let plan = model_reload_plan(&changes, &models, &dependencies, &failed_reloads, &[]);
        assert_eq!(plan.cached, HashSet::from(["models/ship.fbx".to_owned()]));

        let plan = model_reload_plan(&changes, &models, &dependencies, &HashSet::new(), &[]);
        assert!(plan.cached.is_empty());
    }

    #[test]
    fn environment_cache_key_ignores_frame_controls_and_quantizes_sun_direction() {
        let state = EnvironmentState {
            component: EnvironmentComponent {
                hdr: None,
                procedural: Some(ProceduralSkyComponent {
                    zenith_color: [0.2, 0.35, 0.65],
                    horizon_color: [0.65, 0.7, 0.75],
                    ground_color: [0.12, 0.11, 0.1],
                    sun_size_deg: 1.0,
                    sun_intensity: 1.0,
                }),
                intensity: 1.0,
                skybox: true,
            },
            rotation: Mat3::IDENTITY.to_cols_array_2d(),
            sun_direction: Some([0.0, 1.0, 0.0]),
        };
        let key = editor_environment_key(&state);
        let mut frame_controls = state.clone();
        frame_controls.component.intensity = 2.0;
        frame_controls.component.skybox = false;
        assert_eq!(key, editor_environment_key(&frame_controls));

        let mut small_sun_change = state.clone();
        small_sun_change.sun_direction = Some([0.0, 1.0, 0.00005]);
        assert_eq!(key, editor_environment_key(&small_sun_change));
        small_sun_change.sun_direction = Some([0.0, 0.99, 0.14]);
        assert_ne!(key, editor_environment_key(&small_sun_change));

        let mut hdr = state;
        hdr.component.hdr = Some(VirtualPath::parse("/environment/sky.hdr").unwrap());
        hdr.component.procedural = None;
        assert_ne!(key, editor_environment_key(&hdr));
    }

    #[test]
    fn failed_environment_creation_keeps_only_the_same_key() {
        let current = EditorEnvironmentKey::Hdr("environment/a.hdr".to_owned());
        let other = EditorEnvironmentKey::Hdr("environment/b.hdr".to_owned());

        assert_eq!(
            environment_transition(Some(&current), &current, EnvironmentCreation::ResourceError,),
            EnvironmentTransition::Keep
        );
        assert_eq!(
            environment_transition(Some(&current), &other, EnvironmentCreation::MissingSource,),
            EnvironmentTransition::DropToDefault
        );
        assert_eq!(
            environment_transition(Some(&current), &other, EnvironmentCreation::ResourceError,),
            EnvironmentTransition::DropToDefault
        );
    }

    #[test]
    fn successful_environment_creation_replaces_the_current_key() {
        let current = EditorEnvironmentKey::Hdr("environment/a.hdr".to_owned());
        let requested = EditorEnvironmentKey::Hdr("environment/b.hdr".to_owned());

        assert_eq!(
            environment_transition(Some(&current), &requested, EnvironmentCreation::Success,),
            EnvironmentTransition::Replace
        );
    }

    #[test]
    fn lod_materials_for_two_viewports_do_not_replace_each_other() {
        let document = engine_scene::SceneDocument::parse(
            "test",
            r#"
[[objects]]
id = "camera"
[objects.camera]
"#,
        )
        .unwrap();
        let world = World::from_document(&document).unwrap();
        let object = world.handle("camera").unwrap();
        let scene_key = object_material_key(object, "shared.fbx", 1, 0);
        let game_key = object_material_key(object, "shared.fbx", 2, 0);
        let mut cache = HashMap::new();
        cache.insert(scene_key.clone(), "scene texture material");
        cache.insert(game_key.clone(), "game texture material");
        assert_eq!(cache.len(), 2);
        assert_eq!(cache[&scene_key], "scene texture material");
        assert_eq!(cache[&game_key], "game texture material");
    }

    #[test]
    fn capture_eye_keeps_an_object_culled_for_both_panels() {
        let document = engine_scene::SceneDocument::parse(
            "test",
            r#"
[[assets]]
path="/base.fbx"
[[assets]]
path="/lod.fbx"
[[objects]]
id="camera"
[objects.camera]
[[objects]]
id="prop"
[objects.mesh_renderer]
model="/base.fbx"
[objects.lod_group]
cull_distance=20.0
[[objects.lod_group.levels]]
model="/lod.fbx"
distance=10.0
"#,
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let (frame, _) = world.build_frame();
        let prop = world.handle("prop").unwrap();
        // Обе панельные камеры отсекают объект, а capture-камера рядом с ним видит его уровень 0.
        let fov = engine_scene::LOD_REFERENCE_FOV;
        for panel_eye in [Vec3::new(40.0, 0.0, 0.0), Vec3::new(-40.0, 0.0, 0.0)] {
            let mut lod = LodSelector::default();
            assert!(
                visible_mesh_levels(&world, &frame, (panel_eye.into(), fov), &mut lod, |_| (
                    None,
                    &[]
                ))
                .all(|(instance, _)| instance.object != prop)
            );
        }
        let mut lod = LodSelector::default();
        let captured = visible_mesh_levels(
            &world,
            &frame,
            (Vec3::new(5.0, 0.0, 0.0).into(), fov),
            &mut lod,
            |_| (None, &[]),
        )
        .find(|(instance, _)| instance.object == prop)
        .map(|(_, level)| level);
        assert_eq!(captured, Some((0, 0)));
    }

    #[test]
    fn grid_covers_four_thousand_cells_with_world_aligned_coordinates() {
        let (vertices, indices) = grid_mesh();
        for x in [-2000.0, 2000.0] {
            for z in [-2000.0, 2000.0] {
                assert!(
                    vertices
                        .iter()
                        .any(|v| v.position == [x, 0.0, z] && v.uv == [x, z])
                );
            }
        }
        assert!(vertices.iter().all(|vertex| vertex.position[1] == 0.0));
        assert!(
            indices
                .iter()
                .all(|&index| (index as usize) < vertices.len())
        );
        for triangle in indices.as_chunks::<3>().0 {
            let a = Vec3::from_array(vertices[triangle[0] as usize].position);
            let b = Vec3::from_array(vertices[triangle[1] as usize].position);
            let c = Vec3::from_array(vertices[triangle[2] as usize].position);
            let normal = Vec3::from_array(vertices[triangle[0] as usize].normal);
            assert!((b - a).cross(c - a).dot(normal) > 0.0);
        }
    }

    #[test]
    fn grid_follows_the_camera_without_shifting_the_major_lines() {
        for distance in [0.2, 8.0, 25.0] {
            let eye = Vec3::new(12345.0, 20.0, -6789.0);
            let place = WorldPoint::from_meters(eye.to_array());
            let model = grid_model(place, ViewOrigin::Absolute, distance).unwrap();
            let center = model.transform_point3(Vec3::ZERO);
            let step = grid_scale(distance);
            assert_eq!(center.y, 0.0);
            for (origin, camera) in [(center.x, eye.x), (center.z, eye.z)] {
                assert!((origin - camera).abs() <= 2.5 * step);
                assert_eq!((origin / step).round() % 5.0, 0.0);
            }
        }
    }

    #[test]
    fn grid_visibility_depends_on_height_above_or_below_the_plane_not_orbit_radius() {
        let visible = |eye: Vec3, distance| {
            let eye = WorldPoint::from_meters(eye.to_array());
            grid_model(eye, ViewOrigin::Absolute, distance)
        };
        for sign in [-1.0, 1.0] {
            assert!(visible(Vec3::Y * (99.0 * sign), 500.0).is_some());
            assert!(visible(Vec3::Y * (100.0 * sign), 1.0).is_none());
            assert!(visible(Vec3::Y * (120.0 * sign), 1.0).is_none());
        }
    }

    #[test]
    fn grid_surface_is_unlit_and_compiles() {
        let source = grid_surface_source();
        assert_eq!(source.lighting, SurfaceLighting::Unlit);
        assert!(source.properties.is_empty());
        let variants = engine_render::compile_surface_shader(&source)
            .expect("unlit grid surface must compile");
        assert!(!variants.blend.is_empty());
    }

    #[test]
    fn grid_step_follows_the_camera_distance_in_powers_of_ten() {
        assert_eq!(grid_scale(8.0), 1.0);
        assert_eq!(grid_scale(25.0), 10.0);
        assert!((grid_scale(0.2) - 0.1).abs() < 1e-5);
        assert!(grid_scale(0.0) > 0.0);
    }

    #[test]
    fn lod_paths_keep_model_order_and_resolve_texture_inheritance() {
        let mesh = MeshRenderer {
            model: VirtualPath::parse("/models/base.fbx").unwrap(),
            texture: Some(VirtualPath::parse("/textures/base.png").unwrap()),
            material: None,
            materials: Vec::new(),
        };
        let group = LodGroup {
            levels: vec![
                LodLevel {
                    model: "/models/lod1.fbx".to_owned(),
                    texture: Some("/textures/lod.png".to_owned()),
                    distance: Some(10.0),
                    ..LodLevel::default()
                },
                LodLevel {
                    model: "/models/lod2.fbx".to_owned(),
                    texture: None,
                    distance: Some(20.0),
                    ..LodLevel::default()
                },
            ],
            cull_distance: None,
            ..LodGroup::default()
        };
        assert_eq!(
            lod_model_path(&mesh, Some(&group), 0),
            Some("models/base.fbx")
        );
        assert_eq!(
            lod_model_path(&mesh, Some(&group), 1),
            Some("models/lod1.fbx")
        );
        assert_eq!(
            lod_model_path(&mesh, Some(&group), 2),
            Some("models/lod2.fbx")
        );
        assert_eq!(
            lod_texture_path(&mesh, Some(&group), 0),
            Some("textures/base.png")
        );
        assert_eq!(
            lod_texture_path(&mesh, Some(&group), 1),
            Some("textures/lod.png")
        );
        assert_eq!(
            lod_texture_path(&mesh, Some(&group), 2),
            Some("textures/base.png")
        );
    }

    #[test]
    fn projector_image_is_requested_reloaded_and_keeps_the_light_dark_until_it_is_ready() {
        let document = engine_scene::SceneDocument::parse(
            "projector.rvescene",
            "[[assets]]\npath = \"/img/slide.png\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"beam\"\n[objects.spot_light]\nshadows = true\n[objects.projector]\nshape = \"rect\"\nimage = \"/img/slide.png\"\n[[objects]]\nid = \"lamp\"\n[objects.spot_light]\nshadows = true\n",
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let requested: Vec<_> = color_texture_paths(&world).map(|p| p.as_str()).collect();
        assert_eq!(requested, ["img/slide.png"]);

        let key = (
            "img/slide.png".to_owned(),
            TextureColorSpace::Srgb,
            TextureRole::Color,
        );
        let changes = AssetChanges {
            paths: HashSet::from([VirtualPath::parse("/img/slide.png").unwrap()]),
            ..AssetChanges::default()
        };
        assert_eq!(
            changed_texture_keys([&key].into_iter(), &changes),
            std::slice::from_ref(&key)
        );

        let frame = world.build_frame().0;
        let lights = |textures: &HashMap<EditorTextureKey, Option<TextureId>>| {
            let camera = frame.world_camera;
            let mut view = ViewScene::new(&frame, camera, engine_scene::FogQuality::default());
            let (images, sizes) =
                projector_images(&world, textures, |_| Some([512, 256]), |_| None);
            assert_eq!(sizes.len(), images.len());
            view.light(&images);
            assert_eq!(
                view.local_lights.len(),
                view.frame.local_light_positions.len()
            );
            (view.local_lights, view.local_light_shadows)
        };
        let projector = |light: &LocalLight| match light {
            LocalLight::Spot { projector, .. } => *projector,
            LocalLight::Point { .. } => panic!("ожидался spot"),
        };
        // Картинка декодируется, затем не читается: светит только обычный spot.
        for textures in [HashMap::new(), HashMap::from([(key.clone(), None)])] {
            let (lights, shadows) = lights(&textures);
            assert_eq!(lights.len(), 1);
            assert!(projector(&lights[0]).is_none());
            assert_eq!(shadows.len(), 1);
            assert_eq!(shadows[0].light_index, 0);
        }
        // Повторная загрузка заменяет текстуру: вид берёт новую.
        for id in [3, 7] {
            let texture = fake_texture(id);
            let (lights, shadows) = lights(&HashMap::from([(key.clone(), Some(texture))]));
            assert_eq!(lights.len(), 2);
            let projector = projector(&lights[0]).unwrap();
            assert_eq!(
                projector.source,
                Some(engine_render::ProjectorSource::Texture(texture))
            );
            assert_eq!(projector.shape, engine_render::ProjectorShape::Rect);
            assert_eq!(shadows[1].light_index, 1);
        }
    }

    #[test]
    fn scene_without_a_light_uses_the_renderer_default_and_no_shadows() {
        let state = LightState::default();
        let light = frame_light(&state, false);
        assert_eq!(light.direction, DirectionalLight::default().direction);
        assert!(
            SceneRenderer::shadow_cascades(
                camera(),
                ViewOrigin::Absolute,
                1280,
                720,
                &state,
                false
            )
            .is_empty()
        );
    }

    #[test]
    fn scene_light_and_shadow_are_passed_through() {
        let state = LightState {
            direction: [0.0, -1.0, 0.0],
            color: [0.5; 3],
            ambient: [0.1; 3],
            shadow: Some(engine_scene::ShadowSettings {
                distance: 40.0,
                cascades: 2,
            }),
        };
        let light = frame_light(&state, true);
        assert_eq!(light.color, [0.5; 3]);
        assert_eq!(
            SceneRenderer::shadow_cascades(camera(), ViewOrigin::Absolute, 1280, 720, &state, true)
                .len(),
            2
        );
        let without_shadow = LightState {
            shadow: None,
            ..state
        };
        assert!(
            SceneRenderer::shadow_cascades(
                camera(),
                ViewOrigin::Absolute,
                1280,
                720,
                &without_shadow,
                true
            )
            .is_empty()
        );
    }

    #[test]
    fn editor_maps_scene_local_lights_for_each_viewport_frame() {
        let states = [
            LocalLightState::Point {
                position: [1.0, 2.0, 3.0],
                color: [0.25, 0.5, 1.0],
                intensity: 4.0,
                range: 9.0,
                shadows: true,
            },
            LocalLightState::Spot {
                position: [0.0, 0.0, 1.0],
                direction: [0.0, 0.0, -1.0],
                color: [1.0, 0.5, 0.25],
                intensity: 2.0,
                range: 12.0,
                inner_angle_deg: 15.0,
                outer_angle_deg: 30.0,
                shadows: false,
                projector: None,
            },
        ];
        let (lights, shadow_matrices) = render_local_lights(&states, &ProjectorImages::new());
        assert_eq!(shadow_matrices.len(), 1);
        assert_eq!(shadow_matrices[0].light_index, 0);
        assert!(matches!(
            shadow_matrices[0].matrices,
            LocalLightShadowMatrices::Point { .. }
        ));
        assert_eq!(
            lights[0],
            LocalLight::Point {
                position: [1.0, 2.0, 3.0],
                color_intensity: [1.0, 2.0, 4.0],
                range: 9.0,
            }
        );
        assert!(matches!(
            lights[1],
            LocalLight::Spot {
                color_intensity: [2.0, 1.0, 0.5],
                cos_inner_angle,
                cos_outer_angle,
                ..
            } if (cos_inner_angle - 15.0_f32.to_radians().cos()).abs() < 1e-6
                && (cos_outer_angle - 30.0_f32.to_radians().cos()).abs() < 1e-6
        ));

        let ninety_degree = LocalLightState::Spot {
            position: [0.0; 3],
            direction: [0.0, 0.0, -1.0],
            color: [1.0; 3],
            intensity: 1.0,
            range: 5.0,
            inner_angle_deg: 90.0,
            outer_angle_deg: 90.0,
            shadows: true,
            projector: None,
        };
        let (ninety_lights, ninety_shadows) =
            render_local_lights(&[ninety_degree], &ProjectorImages::new());
        assert!(matches!(
            ninety_lights[0],
            LocalLight::Spot {
                cos_inner_angle: 0.0,
                cos_outer_angle: 0.0,
                ..
            }
        ));
        assert!(matches!(
            ninety_shadows.as_slice(),
            [LocalLightShadow {
                light_index: 0,
                matrices: LocalLightShadowMatrices::Spot { .. },
            }]
        ));
    }

    #[test]
    fn scene_valid_local_light_factors_saturate_without_infinity() {
        let document = engine_scene::SceneDocument::parse(
            "lights.rvescene",
            r#"
[[objects]]
id = "camera"
[objects.camera]
[[objects]]
id = "point"
[objects.point_light]
color = [2e38, 1, 0]
intensity = 2
range = 10
[[objects]]
id = "spot"
[objects.spot_light]
color = [2e38, 1, 0]
intensity = 2
range = 10
"#,
        )
        .unwrap();
        let mut world = engine_scene::World::from_document(&document).unwrap();
        let (lights, _) =
            render_local_lights(&world.build_frame().0.local_lights, &ProjectorImages::new());
        assert_eq!(lights.len(), 2);
        for light in lights {
            let color_intensity = match light {
                LocalLight::Point {
                    color_intensity, ..
                }
                | LocalLight::Spot {
                    color_intensity, ..
                } => color_intensity,
            };
            assert_eq!(color_intensity, [f32::MAX, 2.0, 0.0]);
        }
    }
    #[test]
    fn scene_and_game_viewports_build_camera_relative_shadow_cascades() {
        let light = LightState {
            shadow: Some(engine_scene::ShadowSettings {
                distance: 60.0,
                cascades: 3,
            }),
            ..LightState::default()
        };
        let first = camera();
        let mut second = first;
        second.position += Vec3::X * 12.0;
        second.target += Vec3::X * 12.0;
        let first_cascades =
            SceneRenderer::shadow_cascades(first, ViewOrigin::Absolute, 1280, 720, &light, true);
        let second_cascades =
            SceneRenderer::shadow_cascades(second, ViewOrigin::Absolute, 1280, 720, &light, true);
        assert_eq!(first_cascades.len(), 3);
        assert_eq!(second_cascades.len(), 3);
        assert_ne!(first_cascades[0], second_cascades[0]);
    }

    #[test]
    fn scene_material_factors_override_fbx_values_and_unset_fields_are_kept() {
        let base = Material {
            base_color: [0.4, 0.5, 0.6],
            metallic: 0.2,
            roughness: 0.8,
            normal_scale: 0.7,
            ..Material::default()
        };
        let override_material = MaterialOverride {
            base_color: Some([0.8, 0.7, 0.6]),
            metallic: Some(1.0),
            roughness: None,
            wetness: None,
            ripple_strength: None,
            emissive: Some([2.0, 1.0, 0.5]),
            opacity: Some(0.4),
            alpha_mode: Some(engine_scene::MaterialAlphaMode::Mask),
            alpha_cutoff: Some(0.3),
            metallic_roughness_texture: None,
            normal_texture: None,
            emissive_texture: None,
            occlusion_texture: None,
            normal_scale: Some(0.5),
            occlusion_strength: Some(0.25),
            double_sided: Some(true),
        };

        let resolved =
            resolve_material(base, None, Some(&override_material), None, None, None, None);

        assert_eq!(resolved.base_color, [0.8, 0.7, 0.6]);
        assert_eq!(resolved.metallic, 1.0);
        assert_eq!(resolved.roughness, 0.8);
        assert_eq!(resolved.emissive, [2.0, 1.0, 0.5]);
        assert_eq!(resolved.opacity, 0.4);
        assert_eq!(resolved.alpha_mode, AlphaMode::Mask { cutoff: 0.3 });
        assert_eq!(resolved.normal_scale, 0.5);
        assert_eq!(resolved.occlusion_strength, 0.25);
        assert_eq!(resolved.base_color_texture, None);
        assert_eq!(resolved.metallic_roughness_texture, None);
        assert_eq!(resolved.normal_texture, None);
    }

    fn placed(x: f64, origin: ViewOrigin) -> PlacedModel {
        let position = WorldPoint::default().translated([x, 0.5, 0.0]);
        let local = Vec3::from_array(position.in_view(origin).unwrap());
        PlacedModel {
            position,
            model: Mat4::from_translation(local).to_cols_array_2d(),
        }
    }

    fn sector_of(x: f64) -> ViewOrigin {
        let point = WorldPoint::default().translated([x, 0.0, 0.0]);
        ViewOrigin::around(point.exact().unwrap())
    }

    fn motion_handles() -> [ObjectHandle; 3] {
        let document = engine_scene::SceneDocument::parse(
            "motion.rvescene",
            "[[objects]]\nid = \"main\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"game\"\n[objects.camera]\n[[objects]]\nid = \"mesh\"\n[objects.transform]\n",
        )
        .unwrap();
        let world = World::from_document(&document).unwrap();
        ["main", "game", "mesh"].map(|id| world.handle(id).unwrap())
    }

    #[test]
    fn motion_history_advances_with_submitted_frames_and_resets_on_camera_or_play_change() {
        let [main_camera, game_camera, mesh] = motion_handles();
        let origin = sector_of(0.0);
        let (first, next) = (placed(1.0, origin), placed(2.0, origin));
        let mut history = MotionHistory::default();
        history.enter_view(origin);

        history.begin_frame(Some(game_camera), false);
        history.record_current(mesh, first);
        assert_eq!(history.previous_model(mesh), None);
        // Кадр не ушёл на GPU: история остаётся прежней.
        history.finish_frame(true, false);
        assert_eq!(history.previous_model(mesh), None);
        history.begin_frame(Some(game_camera), false);
        history.record_current(mesh, first);
        history.finish_frame(true, true);

        history.begin_frame(Some(game_camera), false);
        history.record_current(mesh, next);
        assert_eq!(history.previous_model(mesh), Some(first.model));
        history.finish_frame(true, true);
        assert_eq!(history.previous_model(mesh), Some(next.model));

        history.begin_frame(Some(main_camera), false);
        assert!(history.reset_pending);
        assert_eq!(history.previous_model(mesh), None);
        history.finish_frame(true, true);
        history.begin_frame(Some(main_camera), true);
        assert!(history.reset_pending);
        assert_eq!(history.previous_model(mesh), None);
    }

    #[test]
    fn hidden_game_panel_resets_only_its_own_history() {
        let [_, camera, mesh] = motion_handles();
        let origin = sector_of(10_000_000.0);
        let mut scene = MotionHistory::default();
        let mut game = MotionHistory::default();
        // Объект движется каждый кадр, Game скрыта на кадрах 2–4.
        for frame in 0..7 {
            let x = 10_000_000.0 + f64::from(frame);
            let game_drawn = !(2..5).contains(&frame);
            for (history, camera) in [(&mut scene, None), (&mut game, Some(camera))] {
                history.enter_view(origin);
                history.begin_frame(camera, true);
                history.record_current(mesh, placed(x, origin));
            }
            let previous = (frame > 0).then(|| placed(x - 1.0, origin).model);
            assert_eq!(scene.previous_model(mesh), previous);
            assert!(!scene.reset_pending);
            match frame {
                // Первый кадр после паузы: ни старой позы, ни скорости за время паузы.
                3..=5 => {
                    assert!(game.reset_pending);
                    assert_eq!(game.previous_model(mesh), None);
                }
                _ => assert_eq!(game.previous_model(mesh), previous),
            }
            scene.finish_frame(true, true);
            game.finish_frame(game_drawn, true);
        }
        assert!(!game.reset_pending);
    }

    #[test]
    fn sector_change_keeps_motion_history_and_mode_change_resets_it() {
        let [_, _, mesh] = motion_handles();
        for base in [0.0, 9_999_360.0, -10_000_384.0] {
            let (left, right) = (sector_of(base + 511.0), sector_of(base + 513.0));
            let mut history = MotionHistory::default();
            assert!(!history.enter_view(left));
            history.begin_frame(None, false);
            history.record_current(mesh, placed(base + 500.37, left));
            history.finish_frame(true, true);
            assert!(!history.enter_view(right));
            history.begin_frame(None, false);
            assert!(!history.reset_pending);
            let expected = placed(base + 500.37, right).model;
            assert_eq!(history.previous_model(mesh), Some(expected));
            history.record_current(mesh, placed(base + 500.37, right));
            history.finish_frame(true, true);

            assert!(history.enter_view(ViewOrigin::Absolute));
            assert!(history.reset_pending);
            assert!(!history.enter_view(ViewOrigin::Absolute));
        }
    }

    #[test]
    fn views_in_different_sectors_show_the_same_exact_world() {
        let document = engine_scene::SceneDocument::parse(
            "views.rvescene",
            "[[objects]]\nid = \"camera\"\n[objects.camera]\nactive = true\n[[objects]]\nid = \"lamp\"\n[objects.transform]\nposition_parts = { sector = [9765, 0, 0], offset = [500.01, 0.0, 0.0] }\n[objects.point_light]\n",
        )
        .unwrap();
        let mut world = World::from_document(&document).unwrap();
        let (frame, _) = world.build_frame();
        let lamp =
            engine_scene::WorldPosition::from_parts([9765, 0, 0], [500.01, 0.0, 0.0]).unwrap();
        // Scene, Game и захват стоят по разные стороны границы сектора.
        for shift in [-3.0, 11.0, 13.0] {
            let position = lamp.translated([shift, 0.0, 5.0]).unwrap();
            let camera = WorldCamera::new(WorldPoint::Exact(position), Vec3::NEG_Z, frame.camera);
            let view = ViewScene::new(&frame, camera, engine_scene::FogQuality::default());
            let light = view.frame.local_light_positions[0]
                .in_view(view.origin())
                .unwrap();
            let relative = Vec3::from_array(light) - view.camera.position;
            assert!(
                relative.distance(Vec3::new(-shift as f32, 0.0, -5.0)) < 1e-4,
                "{relative}"
            );
        }
    }

    #[test]
    fn grid_lines_stay_on_world_multiples_in_every_sector() {
        for x in [600.0, 511.9, 512.1, 10_000_000.0, -10_000_000.0] {
            for distance in [0.2, 8.0, 25.0] {
                let eye = WorldPoint::default().translated([x, 50.0, 3.0]);
                let origin = ViewOrigin::around(eye.exact().unwrap());
                let model = grid_model(eye, origin, distance).unwrap();
                let center = model.w_axis.truncate();
                let world: [f64; 3] =
                    std::array::from_fn(|axis| f64::from(center[axis]) + origin.to_meters()[axis]);
                let step = f64::from(grid_scale(distance));
                assert!(world[1].abs() < 1e-6);
                let cells = world[0] / (5.0 * 10_f64.powf(step.log10().round()));
                assert!((cells - cells.round()).abs() * step < 1e-4, "{x}: {cells}");
                assert!((world[0] - x).abs() <= 2.5 * step + 1e-4);
            }
        }
        // Высота считается от мировой плоскости, а не от центра сектора.
        let high = WorldPoint::default().translated([0.0, 1024.0, 0.0]);
        let origin = ViewOrigin::around(high.exact().unwrap());
        assert!(grid_model(high, origin, 8.0).is_none());
    }

    /// Два объекта с аниматором, использующие одну модель, и один без аниматора.
    fn skin_world() -> World {
        let text = "[[assets]]\npath = \"/models/hero.fbx\"\n[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"hero\"\n[objects.mesh_renderer]\nmodel = \"/models/hero.fbx\"\n[objects.animator]\n[[objects]]\nid = \"guard\"\n[objects.mesh_renderer]\nmodel = \"/models/hero.fbx\"\n[objects.animator]\n[[objects]]\nid = \"prop\"\n[objects.mesh_renderer]\nmodel = \"/models/hero.fbx\"\n";
        World::from_document(&engine_scene::SceneDocument::parse("scene.rvescene", text).unwrap())
            .unwrap()
    }

    fn skin(model: &str, meshes: &[u32]) -> SkinnedObject<u32, u32> {
        SkinnedObject {
            model: model.to_owned(),
            // Одна кость, как у модели `walk_model` в тестах моста.
            joint_count: 1,
            mesh_ids: meshes.to_vec(),
            instances: meshes.iter().map(|mesh| Some(mesh + 100)).collect(),
            lods: Vec::new(),
        }
    }

    fn wanted(entries: &[(ObjectHandle, &str, &[u32])]) -> HashMap<ObjectHandle, WantedSkin<u32>> {
        entries
            .iter()
            .map(|(object, model, meshes)| {
                (*object, ((*model).to_owned(), meshes.to_vec(), Vec::new()))
            })
            .collect()
    }

    #[test]
    fn skin_sync_keeps_matching_instances_and_creates_missing_ones() {
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let current = HashMap::from([(hero, skin("models/hero.fbx", &[1, 2]))]);
        let same = wanted(&[(hero, "models/hero.fbx", &[1, 2])]);
        assert_eq!(plan_skin_sync(&current, &same), SkinSyncPlan::default());
        assert_eq!(
            plan_skin_sync(
                &HashMap::<ObjectHandle, SkinnedObject<u32, u32>>::new(),
                &same
            ),
            SkinSyncPlan {
                release: Vec::new(),
                create: vec![hero],
            },
            "новый аниматор получает экземпляры"
        );
    }

    #[test]
    fn skin_sync_recreates_instances_when_the_model_or_its_parts_change() {
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let current = HashMap::from([(hero, skin("models/hero.fbx", &[1, 2]))]);
        let other_model = plan_skin_sync(&current, &wanted(&[(hero, "models/other.fbx", &[1, 2])]));
        assert_eq!(
            other_model,
            SkinSyncPlan {
                release: vec![hero],
                create: vec![hero],
            }
        );
        let other_parts = plan_skin_sync(&current, &wanted(&[(hero, "models/hero.fbx", &[1, 3])]));
        assert_eq!(other_parts, other_model);
    }

    #[test]
    fn skin_sync_recreates_instances_when_a_lod_level_model_changes() {
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let mut current_skin = skin("models/hero.fbx", &[1]);
        current_skin.lods = vec![
            Some(LodSkin {
                model: "models/hero_lod.fbx".to_owned(),
                mesh_ids: vec![5],
                instances: vec![Some(105)],
                remap: None,
            }),
            None,
        ];
        let current = HashMap::from([(hero, current_skin)]);
        let wanted_lods = |lods: Vec<Option<(&str, Vec<u32>)>>| {
            HashMap::from([(
                hero,
                (
                    "models/hero.fbx".to_owned(),
                    vec![1],
                    lods.into_iter()
                        .map(|lod| lod.map(|(model, meshes)| (model.to_owned(), meshes)))
                        .collect::<Vec<_>>(),
                ),
            )])
        };
        let same = wanted_lods(vec![Some(("models/hero_lod.fbx", vec![5])), None]);
        assert_eq!(plan_skin_sync(&current, &same), SkinSyncPlan::default());
        let recreate = SkinSyncPlan {
            release: vec![hero],
            create: vec![hero],
        };
        for changed in [
            wanted_lods(vec![Some(("models/hero_lod.fbx", vec![6])), None]),
            wanted_lods(vec![
                Some(("models/hero_lod.fbx", vec![5])),
                Some(("models/far.fbx", vec![7])),
            ]),
            wanted_lods(vec![Some(("models/hero_lod.fbx", vec![5]))]),
        ] {
            assert_eq!(plan_skin_sync(&current, &changed), recreate);
        }
    }

    #[test]
    fn removed_animator_releases_only_its_instances_and_new_ones_follow_document_order() {
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let guard = world.handle("guard").unwrap();
        let current = HashMap::from([
            (hero, skin("models/hero.fbx", &[1])),
            (guard, skin("models/hero.fbx", &[1])),
        ]);
        let only_guard = wanted(&[(guard, "models/hero.fbx", &[1])]);
        assert_eq!(
            plan_skin_sync(&current, &only_guard),
            SkinSyncPlan {
                release: vec![hero],
                create: Vec::new(),
            },
            "у guard экземпляры остаются"
        );
        let both = wanted(&[
            (guard, "models/hero.fbx", &[1]),
            (hero, "models/hero.fbx", &[1]),
        ]);
        assert_eq!(
            plan_skin_sync(
                &HashMap::<ObjectHandle, SkinnedObject<u32, u32>>::new(),
                &both
            )
            .create,
            vec![hero, guard],
            "порядок создания совпадает с порядком документа"
        );
    }

    #[test]
    fn palette_indices_follow_the_bridge_order_of_skinned_objects() {
        let mut world = skin_world();
        let hero = world.handle("hero").unwrap();
        let guard = world.handle("guard").unwrap();
        let bridge = AnimationBridge::build(
            &world,
            |_| {
                Ok(std::sync::Arc::new(
                    crate::viewport::animation::test_support::walk_model(),
                ))
            },
            |_| Ok(std::sync::Arc::new(Vec::new())),
        );
        let skins = HashMap::from([
            (guard, skin("models/hero.fbx", &[1])),
            (hero, skin("models/hero.fbx", &[1])),
        ]);
        assert_eq!(
            palette_indices(&world, &skins, Some(&bridge)),
            HashMap::from([(hero, 0), (guard, 1)])
        );
        assert!(
            palette_indices(&world, &skins, None).is_empty(),
            "без моста палитр нет"
        );
        let hero_only = HashMap::from([(hero, skin("models/hero.fbx", &[1]))]);
        assert_eq!(
            palette_indices(&world, &hero_only, Some(&bridge)),
            HashMap::from([(hero, 0)])
        );
        world.set_mesh_visible(hero, false).unwrap();
        assert_eq!(
            palette_indices(&world, &skins, Some(&bridge)),
            HashMap::from([(guard, 0)])
        );
    }

    #[test]
    fn palette_of_another_joint_count_is_not_bound_and_is_reported() {
        // Регрессия: палитра моста старой модели (1 кость) не должна попадать в меш с 2 костями.
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let bridge = AnimationBridge::build(
            &world,
            |_| {
                Ok(std::sync::Arc::new(
                    crate::viewport::animation::test_support::walk_model(),
                ))
            },
            |_| Ok(std::sync::Arc::new(Vec::new())),
        );
        let mut two_joints = skin("models/hero.fbx", &[1]);
        two_joints.joint_count = 2;
        let skins = HashMap::from([(hero, two_joints)]);
        assert!(palette_indices(&world, &skins, Some(&bridge)).is_empty());
        assert_eq!(
            palette_mismatches(&skins, &bridge),
            vec![(hero, "models/hero.fbx".to_owned())]
        );
    }

    #[test]
    fn palette_mismatch_warns_once_and_again_after_the_palette_matched() {
        // Регрессия: после того как палитра снова совпала, новое несоответствие молчало.
        let world = skin_world();
        let hero = world.handle("hero").unwrap();
        let mismatch = vec![(hero, "models/hero.fbx".to_owned())];
        let mut reported = HashSet::new();
        assert_eq!(mismatch_warnings(&mut reported, mismatch.clone()).len(), 1);
        assert!(
            mismatch_warnings(&mut reported, mismatch.clone()).is_empty(),
            "пока несоответствие держится, предупреждение не повторяется"
        );
        assert!(
            mismatch_warnings(&mut reported, Vec::new()).is_empty(),
            "палитра совпала"
        );
        assert_eq!(
            mismatch_warnings(&mut reported, mismatch).len(),
            1,
            "новое несоответствие выводится снова"
        );
    }

    #[test]
    fn failed_particle_replacement_keeps_previous_entry() {
        let mut entries = HashMap::from([(1u32, "old")]);
        let result: Result<Option<&str>, &str> =
            replace_entry(&mut entries, 1, || Err("create failed"));
        assert_eq!(result, Err("create failed"));
        assert_eq!(entries.get(&1), Some(&"old"));
    }

    #[test]
    fn successful_particle_replacement_returns_previous_for_destruction() {
        let mut entries = HashMap::from([(1u32, "old")]);
        let previous = replace_entry::<_, _, ()>(&mut entries, 1, || Ok("new")).unwrap();
        assert_eq!(previous, Some("old"));
        assert_eq!(entries.get(&1), Some(&"new"));
    }

    #[test]
    fn first_particle_creation_has_no_previous_entry() {
        let mut entries = HashMap::new();
        let previous = replace_entry::<u32, &str, ()>(&mut entries, 7, || Ok("new")).unwrap();
        assert_eq!(previous, None);
        assert_eq!(entries.get(&7), Some(&"new"));
    }

    #[derive(Default)]
    struct FakeTerrainPublisher {
        capacities: Vec<u32>,
        destroyed: Vec<usize>,
        free: usize,
        groups: Vec<usize>,
        uploaded: std::collections::BTreeMap<[i32; 2], TerrainChunkBuffers>,
        fail_create: bool,
        not_ready: bool,
        live: std::collections::BTreeMap<usize, u32>,
        retired: Vec<(usize, usize)>,
        release_delay: usize,
        peak: u32,
        budget_only: bool,
        fail_publish: Option<usize>,
    }

    impl TerrainResourcePublisher for FakeTerrainPublisher {
        type Id = usize;

        fn create(
            &mut self,
            _: &EditorTerrain,
            capacity: u32,
            _: &mut ConsoleLog,
        ) -> Result<Option<usize>, RenderError> {
            if self.not_ready {
                return Ok(None);
            }
            self.capacities.push(capacity);
            if self.fail_create {
                return Err(RenderError::InvalidTerrain("create failed".into()));
            }
            let slots = self.live.values().sum::<u32>() + capacity;
            assert!(slots <= 1024, "slot budget exceeded: {slots}");
            self.peak = self.peak.max(slots);
            self.live.insert(self.capacities.len(), capacity);
            self.free = capacity as usize;
            Ok(Some(self.capacities.len()))
        }

        fn publish(
            &mut self,
            id: usize,
            _: &[[i32; 2]],
            chunks: &[TerrainChunkBuffers],
        ) -> Result<(), RenderError> {
            self.groups.push(chunks.len());
            if self.fail_publish == Some(id) {
                return Err(RenderError::InvalidTerrain("publish failed".into()));
            }
            if !self.budget_only {
                self.uploaded
                    .extend(chunks.iter().map(|c| (c.coord, c.clone())));
            }
            self.free = self
                .free
                .checked_sub(chunks.len())
                .ok_or_else(|| RenderError::InvalidTerrain("capacity exhausted".into()))?;
            Ok(())
        }

        fn free_slots(&mut self, _: usize) -> Result<usize, RenderError> {
            Ok(self.free)
        }

        fn allocated(&self, id: usize) -> bool {
            self.live.contains_key(&id)
        }

        fn destroy(&mut self, id: usize) -> Result<(), RenderError> {
            assert!(!self.destroyed.contains(&id), "double destroy");
            self.destroyed.push(id);
            if self.release_delay == 0 {
                self.live.remove(&id);
            } else {
                self.retired.push((id, self.release_delay));
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct TerrainTest {
        publisher: FakeTerrainPublisher,
        terrains: EditorTerrains,
        resources: TerrainResources<usize>,
    }

    impl TerrainTest {
        fn new() -> Self {
            let mut test = Self::default();
            let mut desc =
                engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                    0,
                    "Default",
                    "default.png",
                )]);
            desc.chunks.push(ChunkCoord::new(0, 0));
            test.terrains
                .add_loaded("a.rveterrain".into(), Terrain::new(desc).unwrap())
                .unwrap();
            test.sync();
            test
        }

        fn sync(&mut self) {
            self.sync_at(None, 0);
        }

        fn sync_at(&mut self, stroke: Option<u64>, millis: u64) {
            let referenced = self.terrains.iter().map(EditorTerrain::slot).collect();
            self.sync_referenced(stroke, millis, &referenced);
        }

        fn sync_referenced(&mut self, stroke: Option<u64>, millis: u64, referenced: &HashSet<u64>) {
            for (_, remaining) in &mut self.publisher.retired {
                *remaining = remaining.saturating_sub(1);
            }
            for (id, remaining) in &self.publisher.retired {
                if *remaining == 0 {
                    self.publisher.live.remove(id);
                }
            }
            self.publisher
                .retired
                .retain(|(_, remaining)| *remaining > 0);
            sync_terrain_resources(
                &mut self.publisher,
                &mut self.resources,
                &mut self.terrains,
                &streamed::Routes {
                    placements: referenced.iter().map(|&s| (s, 1)).collect(),
                    ..Default::default()
                },
                &mut ConsoleLog::default(),
                stroke,
                Duration::from_millis(millis),
            )
            .unwrap();
        }

        fn replace_chunk(&mut self) {
            let edit = crate::terrain_edit::TerrainEdit::AddChunk {
                slot: 0,
                coord: ChunkCoord::new(1, 0),
            };
            self.terrains.apply_edit(&edit, true).unwrap();
            self.terrains.apply_edit(&edit, false).unwrap();
            self.sync();
        }
    }

    fn nine_placement_scene(files: &crate::terrain_edit::streaming_tests::Files) -> EditorScene {
        let mut text = crate::terrain_edit::streaming_tests::SCENE.to_owned();
        for i in 1..9 {
            text.push_str(&format!("[[objects]]\nid='copy{i}'\nstatic=true\n[objects.terrain]\nterrain='/land.rveterrain'\n"));
        }
        files.open_as(&text)
    }

    fn compatibility_frame(scene: &mut EditorScene, test: &mut TerrainTest) {
        let previous = test.publisher.groups.len();
        let routes = streamed::Routes::new(scene);
        sync_terrain_resources(
            &mut test.publisher,
            &mut test.resources,
            scene.terrains_mut(),
            &routes,
            &mut ConsoleLog::default(),
            None,
            Duration::ZERO,
        )
        .unwrap();
        assert!(test.publisher.groups[previous..].iter().sum::<usize>() <= 16);
    }

    fn sync_compatibility(scene: &mut EditorScene, test: &mut TerrainTest) {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            compatibility_frame(scene, test);
            if test.resources.uploads.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "legacy upload stalled");
            std::thread::yield_now();
        }
    }

    #[test]
    fn terrain_placement_growth_keeps_the_last_reservation_until_extra_buffers_fit() {
        let mut budget = PlacementBudget::Ordinary(None);
        let fail = || Err(RenderError::InvalidTerrain("no GPU memory".into()));
        assert!(budget.fit_ordinary(9, 8, fail).is_err());
        assert_eq!(budget.limit(), Some(8));
        assert!(!budget.streamed());
        budget.fit_ordinary(9, 8, fail).unwrap();
        let mut seen = BTreeMap::new();
        assert_eq!(
            (0..9)
                .filter(|_| admit_placement(&mut seen, 0, budget.limit()))
                .count(),
            8
        );
        budget.fit_ordinary(9, 8, || Ok(())).unwrap();
        assert_eq!(budget.limit(), None);
        budget
            .fit_ordinary(8, 9, || panic!("no new buffers needed"))
            .unwrap();
        let mut streamed = PlacementBudget::Hierarchy(6);
        streamed
            .fit_ordinary(7, 6, || panic!("a hierarchy must use a replacement window"))
            .unwrap();
        assert_eq!(streamed.limit(), Some(6));
    }

    #[test]
    fn terrain_compatibility_renders_nine_placements_of_a_paged_legacy_scene_in_both_views() {
        use crate::terrain_edit::streaming_tests::{Files, grid};
        let files = Files::new(grid(9, 1));
        let mut scene = nine_placement_scene(&files);
        let routes = streamed::Routes::new(&scene);
        let terrain = scene.terrain_for_object("earth").unwrap();
        assert_eq!(
            TerrainUsage::Views(&routes).pairs(terrain).unwrap(),
            (18, false)
        );
        assert_eq!(
            TerrainUsage::Generator(&scene).pairs(terrain).unwrap(),
            (9, true)
        );
        let mut test = TerrainTest::default();
        test.publisher.budget_only = true;
        let data = scene
            .terrain_for_object("earth")
            .unwrap()
            .pages()
            .unwrap()
            .clone();
        assert_eq!(data.metrics().0, 0);
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(test.publisher.groups.iter().sum::<usize>(), 81);
        assert_eq!(test.publisher.capacities.len(), 1);
        assert_eq!(data.metrics().0, 81);
        assert!(data.metrics().2 <= crate::terrain_edit::pages::CACHE_PAGES as u64);
        let instances = (1..=9)
            .map(|object| TerrainInstance {
                layer: 31,
                object: ObjectHandle::from_abi(object).unwrap(),
                path: VirtualPath::parse("land.rveterrain").unwrap(),
                position: WorldPoint::from_meters([object as f32, 0., 0.]),
                origin: [object as f32, 0., 0.],
                casts_shadow: true,
            })
            .collect::<Vec<_>>();
        for _ in 0..2 {
            assert_eq!(
                terrain_draws(&test.resources, scene.terrains(), &instances).count(),
                9
            );
        }
        streamed::check_capture(&scene).unwrap();
        let initial = data.lookups();
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(data.lookups(), initial);
        assert_eq!(test.publisher.groups.iter().sum::<usize>(), 81);

        use crate::terrain_brush::{Tool, tests::brush};
        test.publisher.budget_only = false;
        let groups = test.publisher.groups.len();
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
            .unwrap();
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(&test.publisher.groups[groups..], &[16]);
        assert_eq!(test.publisher.capacities.len(), 1);
        for c in [[-1, -1], [0, -1], [-1, 0], [0, 0]] {
            assert!(test.publisher.uploaded[&c].heights_q.iter().any(|q| *q > 0));
        }
        // Free the previous sixteen slots at the simulated frame fence.
        test.publisher.free = 16;
        assert!(scene.undo());
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(&test.publisher.groups[groups..], &[16, 16]);
        assert!(
            test.publisher
                .uploaded
                .values()
                .all(|c| c.heights_q.iter().all(|q| *q == 0))
        );
    }

    #[test]
    fn terrain_compatibility_cancels_a_partial_resource_and_waits_for_retry_on_upload_error() {
        use crate::terrain_brush::{Tool, tests::brush};
        use crate::terrain_edit::streaming_tests::{Files, grid};
        let files = Files::new(grid(9, 1));
        let mut scene = nine_placement_scene(&files);
        let mut test = TerrainTest::default();
        test.publisher.not_ready = true;
        compatibility_frame(&mut scene, &mut test);
        assert!(test.resources.awaits_creation() && test.publisher.capacities.is_empty());
        test.publisher.not_ready = false;
        compatibility_frame(&mut scene, &mut test);
        compatibility_frame(&mut scene, &mut test);
        assert!(test.resources.reader.is_some());
        assert!(test.resources.visible.is_empty());
        scene
            .apply_terrain_brush_path(0, brush(Tool::Raise), [[0., 0.]])
            .unwrap();
        test.publisher.fail_publish = Some(2);
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(test.publisher.destroyed, [1, 2]);
        assert!(test.resources.visible.is_empty());
        assert!(
            scene
                .terrain_for_object("earth")
                .unwrap()
                .render_error()
                .unwrap()
                .contains("publish failed")
        );
        compatibility_frame(&mut scene, &mut test);
        assert_eq!(test.publisher.capacities.len(), 2);
        test.publisher.budget_only = true;
        scene
            .terrains_mut()
            .iter_mut()
            .next()
            .unwrap()
            .retry_render();
        sync_compatibility(&mut scene, &mut test);
        let visible = test.resources.values().next().unwrap();
        assert_eq!(visible.id, 3);
        assert_eq!(
            visible.revision,
            scene.terrain_for_object("earth").unwrap().revision()
        );
    }

    #[test]
    fn terrain_compatibility_admits_one_path_at_a_time_and_releases_the_queue() {
        use crate::terrain_edit::streaming_tests::{Files, SCENE, grid};
        let files = Files::new(grid(9, 17));
        let assets = &files.assets;
        std::fs::copy(
            assets.join("land.rveterrain"),
            assets.join("ridge.rveterrain"),
        )
        .unwrap();
        std::fs::create_dir(assets.join("ridge.chunks")).unwrap();
        for entry in std::fs::read_dir(assets.join("land.chunks")).unwrap() {
            let entry = entry.unwrap();
            std::fs::copy(
                entry.path(),
                assets.join("ridge.chunks").join(entry.file_name()),
            )
            .unwrap();
        }
        let mut text = format!("[[assets]]\npath='/ridge.rveterrain'\n{SCENE}");
        for (path, first) in [("land", 1), ("ridge", 0)] {
            for i in first..9 {
                text.push_str(&format!("[[objects]]\nid='{path}{i}'\nstatic=true\n[objects.terrain]\nterrain='/{path}.rveterrain'\n"));
            }
        }
        let mut scene = files.open_as(&text);
        let mut test = TerrainTest::default();
        test.publisher.budget_only = true;
        compatibility_frame(&mut scene, &mut test);
        assert_eq!(test.resources.uploads.len(), 2);
        assert_eq!(test.publisher.live.len(), 1);
        assert!(test.resources.reader.is_some());
        sync_compatibility(&mut scene, &mut test);
        assert_eq!(test.resources.visible.len(), 2);
        assert_eq!(test.publisher.groups.iter().sum::<usize>(), 162);
        assert!(test.resources.reader.is_none());
    }

    #[test]
    fn terrain_compatibility_reports_a_bad_halo_and_never_publishes_partial_data() {
        use crate::terrain_edit::streaming_tests::{Files, grid};
        let files = Files::new(grid(9, 1));
        let mut scene = nine_placement_scene(&files);
        let bad = files.chunk(ChunkCoord::new(-3, -3));
        std::fs::write(&bad, b"damaged").unwrap();
        let mut test = TerrainTest::default();
        sync_compatibility(&mut scene, &mut test);
        let error = scene
            .terrain_for_object("earth")
            .unwrap()
            .render_error()
            .unwrap();
        assert!(
            error.contains(bad.file_name().unwrap().to_str().unwrap()),
            "{error}"
        );
        assert!(test.resources.is_empty() && test.publisher.live.is_empty());
        assert!(test.publisher.groups.is_empty());
    }

    #[test]
    fn preview_budget_releases_large_real_and_charges_retirement_before_replacement() {
        for chunks in [247, 248, 1024] {
            let mut test = TerrainTest::new();
            let key = (test.terrains.registry_id, 0);
            let real_capacity = terrain_capacity(chunks);
            test.resources.get_mut(&key).unwrap().capacity = real_capacity;
            test.publisher.live.insert(1, real_capacity);
            test.publisher.release_delay = 3;
            test.resources.suspended = Some(key);
            let mut preview = TerrainResources {
                exact_capacity: true,
                ..Default::default()
            };
            let ready = prepare_preview_budget(
                &mut test.publisher,
                &mut test.resources,
                &mut preview,
                key,
                256,
            )
            .unwrap();
            assert_eq!(ready, chunks != 1024);
            if !ready {
                assert!(test.resources.is_empty());
                assert!(test.publisher.allocated(1));
                for _ in 0..3 {
                    test.sync();
                }
                assert!(!test.publisher.allocated(1));
                assert!(
                    prepare_preview_budget(
                        &mut test.publisher,
                        &mut test.resources,
                        &mut preview,
                        key,
                        256
                    )
                    .unwrap()
                );
            }
            let id = test
                .publisher
                .create(
                    test.terrains.by_slot(0).unwrap(),
                    256,
                    &mut ConsoleLog::default(),
                )
                .unwrap()
                .unwrap();
            retire_terrain(&mut test.publisher, &mut preview, key, id, 256).unwrap();
            // Full replacement retires the preview first; its capacity remains charged.
            for (key, retired) in preview.retired.drain() {
                test.resources
                    .retired
                    .entry(key)
                    .or_default()
                    .extend(retired);
            }
            test.resources.suspended = None;
            let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
            let mut after = before.clone();
            after
                .render
                .get_or_insert_with(Default::default)
                .lod_base_distance = Some(300.0);
            test.terrains
                .apply_edit(
                    &crate::terrain_edit::TerrainEdit::SetManifest {
                        slot: 0,
                        before,
                        after,
                    },
                    true,
                )
                .unwrap();
            // A sparse CPU fixture is enough to exercise a replacement allocation
            // of the original size without allocating 1024 CPU chunks in this test.
            let entry = test.terrains.by_slot(0).unwrap();
            test.resources.uploads.insert(
                key,
                TerrainUpload {
                    patch: false,
                    revision: entry.revision(),
                    resource: None,
                    remaining: entry.desc().chunks.iter().copied().collect(),
                    total: chunks,
                    started: Instant::now(),
                    max_batch: Duration::ZERO,
                },
            );
            for _ in 0..10 {
                test.sync();
            }
            assert_eq!(test.resources[&key].capacity, real_capacity);
            assert!(test.resources.uploads.is_empty());
            assert!(test.publisher.peak <= 1024);
            assert!(!test.publisher.allocated(id));
        }
    }
    #[test]
    fn preview_draws_replace_scene_only_and_preserve_each_instance_origin() {
        let mut test = TerrainTest::new();
        let key = (test.terrains.registry_id, 0);
        let mut preview = TerrainResources::default();
        let mut gpu = test.resources.remove(&key).unwrap();
        gpu.id = 99;
        preview.insert(key, gpu);
        test.sync();
        let instances = [[20.0, 2.0, 30.0], [-30.0, 5.0, 100.0]].map(|origin| TerrainInstance {
            layer: 31,
            object: ObjectHandle::from_abi(1).unwrap(),
            path: VirtualPath::parse("a.rveterrain").unwrap(),
            position: WorldPoint::from_meters(origin),
            origin,
            casts_shadow: true,
        });
        let game = terrain_draws(&test.resources, &test.terrains, &instances)
            .map(|(id, _)| id)
            .collect::<Vec<_>>();
        let scene = scene_terrain_draws(
            &test.resources,
            &preview,
            &test.terrains,
            &instances,
            [256.0, 0.0, -512.0],
        );
        assert_eq!(game.len(), 2);
        assert!(game.iter().all(|id| *id != 99));
        assert_eq!(
            scene,
            vec![
                (99, WorldPoint::from_meters([276.0, 2.0, -482.0]), true, 31),
                (99, WorldPoint::from_meters([226.0, 5.0, -412.0]), true, 31)
            ]
        );
        // While an extra instance waits on its replacement, both ordinary
        // viewports respect the last published hierarchy's placement budget.
        test.resources.get_mut(&key).unwrap().placements = PlacementBudget::Hierarchy(1);
        assert_eq!(
            terrain_draws(&test.resources, &test.terrains, &instances).count(),
            1
        );
        let old = scene_terrain_draws(
            &test.resources,
            &TerrainResources::default(),
            &test.terrains,
            &instances,
            [0.; 3],
        );
        assert_eq!(old.len(), 1);
        assert_eq!(old[0].1, instances[0].position);
    }

    #[test]
    fn preview_retirement_wait_keeps_previous_picture() {
        let mut test = TerrainTest::new();
        let key = (test.terrains.registry_id, 0);
        let mut preview = TerrainResources {
            exact_capacity: true,
            ..Default::default()
        };
        preview.insert(key, test.resources.remove(&key).unwrap());
        test.publisher.release_delay = 3;
        let retired = test
            .publisher
            .create(
                test.terrains.by_slot(0).unwrap(),
                800,
                &mut ConsoleLog::default(),
            )
            .unwrap()
            .unwrap();
        retire_terrain(&mut test.publisher, &mut test.resources, key, retired, 800).unwrap();
        assert!(
            !prepare_preview_budget(
                &mut test.publisher,
                &mut test.resources,
                &mut preview,
                key,
                256
            )
            .unwrap()
        );
        assert_eq!(preview[&key].id, 1);
        assert!(test.publisher.allocated(1));
        assert!(!test.publisher.destroyed.contains(&1));
        test.resources.suspended = Some(key);
        for _ in 0..3 {
            test.sync();
        }
        assert!(
            prepare_preview_budget(
                &mut test.publisher,
                &mut test.resources,
                &mut preview,
                key,
                256
            )
            .unwrap()
        );
        assert_eq!(preview[&key].id, 1);
    }

    #[test]
    fn failed_preview_upload_retires_partial_resource() {
        let mut test = TerrainTest::new();
        let key = (test.terrains.registry_id, 0);
        let mut preview = TerrainResources {
            exact_capacity: true,
            ..Default::default()
        };
        test.publisher.release_delay = 3;
        test.publisher.fail_publish = Some(2);
        assert!(
            prepare_preview_budget(
                &mut test.publisher,
                &mut test.resources,
                &mut preview,
                key,
                1
            )
            .unwrap()
        );
        assert!(
            advance_terrain_upload(
                &mut test.publisher,
                &mut preview,
                key,
                test.terrains.by_slot(0).unwrap(),
                &mut ConsoleLog::default()
            )
            .is_err()
        );
        assert!(preview.is_empty());
        assert!(preview.uploads.is_empty());
        assert_eq!(preview.retired[&key], vec![(2, 1)]);
        assert!(test.publisher.allocated(2));
        assert!(test.resources.contains_key(&key));
    }

    #[test]
    #[ignore = "writes a temporary external project for the release window smoke test"]
    fn write_large_terrain_project() {
        let root = std::env::temp_dir().join(format!("rve-gpu-1024-{}", std::process::id()));
        let assets = root.join("Assets");
        std::fs::create_dir_all(assets.join("world.chunks")).unwrap();
        std::fs::copy(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../examples/demo-game/Assets/terrain/hills.layers/ground.png"),
            assets.join("ground.png"),
        )
        .unwrap();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0,
            "Ground",
            "/ground.png",
        )]);
        desc.chunks = (0..1024).map(|n| ChunkCoord::new(n % 32, n / 32)).collect();
        for coord in &desc.chunks {
            let mut chunk = engine_terrain::TerrainChunk::new(*coord, 0).unwrap();
            let heights: Vec<_> = (0..257 * 257)
                .map(|n| i64::from(coord.x) * 256 + (n % 257) as i64)
                .collect();
            chunk.replace_heights_q(&heights).unwrap();
            std::fs::write(
                assets.join(format!("world.chunks/c_{}_{}.rvetchunk", coord.x, coord.z)),
                chunk.encode().unwrap(),
            )
            .unwrap();
        }
        std::fs::write(assets.join("world.rveterrain"), desc.to_toml().unwrap()).unwrap();
        std::fs::write(root.join("bootstrap.rves"), "WindowSizeX=1920\nWindowSizeY=1080\nWindowTitle=GPU Smoke 1024\nAllowMultipleInstances=true\n").unwrap();
        std::fs::write(
            root.join("project.rveproject"),
            r#"id = "gpu-smoke"
name = "GPU Smoke 1024"
version = "1.0.0"
start_scene = "/world.rvescene"
[[scenes]]
path = "/world.rvescene"
enabled = true
"#,
        )
        .unwrap();
        std::fs::write(
            assets.join("world.rvescene"),
            r#"
[[assets]]
path = "/world.rveterrain"
[[objects]]
id = "sun"
name = "Sun"
[objects.transform]
rotation = [-45.0, 30.0, 0.0]
[objects.directional_light]
color = [1.0, 1.0, 1.0]
ambient = [0.3, 0.3, 0.3]
[[objects]]
id = "terrain"
name = "Terrain 1024"
static = true
[objects.terrain]
terrain = "/world.rveterrain"

[[objects]]
id = "camera"
name = "Camera"
[objects.transform]
position = [8.0, 6.0, 8.0]
rotation = [-25.0, 45.0, 0.0]
[objects.camera]
active = true
"#,
        )
        .unwrap();
        println!("GPU_SMOKE_PROJECT={}", root.display());
    }

    #[test]
    fn waiting_terrain_upload_keeps_background_redraw_active() {
        let mut resources = TerrainResources::<usize>::default();
        assert!(!resources.needs_redraw());
        let terrains = EditorTerrains::default();
        resources.uploads.insert(
            (terrains.registry_id, 0),
            TerrainUpload {
                patch: false,
                revision: 0,
                resource: None,
                remaining: BTreeSet::from([ChunkCoord::new(0, 0)]),
                total: 1,
                started: Instant::now(),
                max_batch: Duration::ZERO,
            },
        );
        assert!(resources.needs_redraw());
        resources.uploads.clear();
        resources
            .retired
            .insert((terrains.registry_id, 0), vec![(1, 512)]);
        assert!(resources.needs_redraw());
        resources.retired.clear();
        assert!(!resources.needs_redraw());
    }

    #[test]
    fn staged_upload_waits_for_stroke_commit_without_recreating_each_frame() {
        let mut test = TerrainTest::default();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Ground", "a.png",
        )]);
        desc.chunks = (0..32).map(|x| ChunkCoord::new(x, 0)).collect();
        test.terrains
            .add_loaded("a.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        test.sync();
        let creates = test.publisher.capacities.len();
        let edit = crate::terrain_edit::TerrainEdit::AddChunk {
            slot: 0,
            coord: ChunkCoord::new(32, 0),
        };
        for frame in 1..10 {
            test.terrains.apply_edit(&edit, frame % 2 == 1).unwrap();
            test.sync_at(Some(0), frame * 34);
            assert_eq!(test.publisher.capacities.len(), creates);
        }
        for _ in 0..20 {
            test.sync();
        }
        assert!(test.resources.uploads.is_empty());
        let entry = test.terrains.by_slot(0).unwrap();
        for buffers in
            terrain_chunk_buffers(entry.terrain(), entry.desc().chunks.iter().copied()).unwrap()
        {
            assert_eq!(test.publisher.uploaded[&buffers.coord], buffers);
        }
    }

    #[test]
    fn terrain_upload_budget_guarantees_progress_and_bounds_work() {
        assert!(terrain_upload_budget_allows(0, Duration::from_secs(1)));
        assert!(terrain_upload_budget_allows(15, Duration::from_millis(7)));
        assert!(!terrain_upload_budget_allows(1, Duration::from_millis(8)));
        assert!(!terrain_upload_budget_allows(16, Duration::ZERO));
    }

    #[test]
    fn full_replacement_obeys_capacity_and_upload_budget() {
        use crate::terrain_edit::TerrainEdit;
        for count in [1, 16, 247, 248, 1008, 1024] {
            let mut test = TerrainTest::default();
            test.publisher.release_delay = 3;
            test.publisher.budget_only = true;
            let mut desc =
                engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
                    0, "Ground", "a.png",
                )]);
            desc.chunks = (0..count)
                .map(|n| ChunkCoord::new(n % 32, n / 32))
                .collect();
            test.terrains
                .add_loaded("a.rveterrain".into(), Terrain::new(desc).unwrap())
                .unwrap();
            test.sync();
            if count <= 16 {
                assert!(test.resources.uploads.is_empty());
                assert_eq!(test.publisher.groups, vec![count as usize]);
            }
            for _ in 0..count + 1 {
                test.sync();
            }
            assert!(test.resources.uploads.is_empty());
            let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
            let mut after = before.clone();
            after
                .render
                .get_or_insert_with(Default::default)
                .lod_base_distance = Some(300.0);
            let edit = TerrainEdit::SetManifest {
                slot: 0,
                before,
                after,
            };
            test.terrains.apply_edit(&edit, true).unwrap();
            test.sync();
            if count >= 248 {
                assert!(test.resources.is_empty());
            } else if count > 16 {
                assert_eq!(test.resources[&(test.terrains.registry_id, 0)].id, 1);
            }
            if count == 247 {
                test.sync();
            }
            // Undo while waiting or filling restarts with the current revision.
            test.terrains.apply_edit(&edit, false).unwrap();
            for _ in 0..count + 10 {
                test.sync();
            }
            assert!(test.resources.uploads.is_empty());
            assert_eq!(test.resources.len(), 1);
            assert!(test.publisher.peak <= 1024);
            assert!(test.publisher.groups.iter().all(|n| *n <= 16));
            test.terrains.apply_edit(&edit, true).unwrap();
            test.sync();
            // Deleting the last referencing object keeps the CPU registry for Undo.
            let retained = test.terrains.by_slot(0).unwrap().terrain_arc();
            for _ in 0..5 {
                test.sync_referenced(None, 0, &HashSet::new());
            }
            assert!(test.publisher.live.is_empty());
            assert!(test.resources.uploads.is_empty());
            assert!(test.resources.is_empty());
            assert_eq!(test.terrains.by_slot(0).unwrap().terrain_arc(), retained);
        }
    }

    #[test]
    fn retired_preview_capacity_delays_creation_until_actual_release() {
        let mut test = TerrainTest::new();
        let key = (test.terrains.registry_id, 0);
        // An oversized resource remains oversized after its CPU terrain has shrunk.
        test.resources.get_mut(&key).unwrap().capacity = 512;
        test.publisher.live.insert(1, 512);
        test.publisher.release_delay = 3;
        let preview = test
            .publisher
            .create(
                test.terrains.by_slot(0).unwrap(),
                498,
                &mut ConsoleLog::default(),
            )
            .unwrap()
            .unwrap();
        retire_terrain(&mut test.publisher, &mut test.resources, key, preview, 498).unwrap();
        let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
        let mut after = before.clone();
        after
            .render
            .get_or_insert_with(Default::default)
            .lod_base_distance = Some(300.0);
        test.terrains
            .apply_edit(
                &crate::terrain_edit::TerrainEdit::SetManifest {
                    slot: 0,
                    before,
                    after,
                },
                true,
            )
            .unwrap();
        test.sync();
        assert!(test.resources.uploads[&key].resource.is_none());
        assert_eq!(test.publisher.capacities.len(), 2);
        for _ in 0..5 {
            test.sync();
        }
        assert!(test.resources.uploads.is_empty());
        assert_eq!(test.resources.len(), 1);
        assert!(test.publisher.peak <= 1024);
        test.terrains = EditorTerrains::default();
        for _ in 0..5 {
            test.sync();
        }
        assert!(test.publisher.live.is_empty());
    }

    #[test]
    fn partial_upload_failure_retry_and_removal_release_every_resource() {
        let mut test = TerrainTest::default();
        let mut desc = engine_terrain::TerrainDesc::new(vec![engine_terrain::TerrainLayer::new(
            0, "Ground", "a.png",
        )]);
        desc.chunks = (0..247).map(|x| ChunkCoord::new(x % 16, x / 16)).collect();
        test.terrains
            .add_loaded("a.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        for _ in 0..249 {
            test.sync();
        }
        test.publisher.release_delay = 3;
        let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
        let mut after = before.clone();
        after
            .render
            .get_or_insert_with(Default::default)
            .lod_base_distance = Some(300.0);
        let edit = crate::terrain_edit::TerrainEdit::SetManifest {
            slot: 0,
            before,
            after,
        };
        test.terrains.apply_edit(&edit, true).unwrap();
        test.sync(); // Allocate the replacement.
        test.sync(); // First group succeeds. Fail the next group.
        test.publisher.fail_publish = Some(2);
        test.sync();
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_some());
        assert_eq!(test.resources.len(), 1);
        assert!(test.resources.needs_redraw());
        test.publisher.fail_publish = None;
        test.terrains.iter_mut().next().unwrap().retry_render();
        test.sync();
        let key = (test.terrains.registry_id, 0);
        assert!(test.resources.uploads[&key].resource.is_none());
        assert!(test.resources.needs_redraw());
        for _ in 0..257 {
            test.sync();
        }
        assert!(test.resources.uploads.is_empty());
        assert!(test.publisher.peak <= 1024);
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
        test.terrains = EditorTerrains::default();
        for _ in 0..5 {
            test.sync();
        }
        assert!(test.publisher.live.is_empty());
    }

    #[test]
    fn original_terrain_probes_unsaved_headers_before_decoding_and_resampling() {
        use engine_terrain::{TerrainDesc, TerrainLayer};
        let probe = |width, height, count, limit, full| {
            let mut bytes = Vec::new();
            drop(
                png::Encoder::new(&mut bytes, width, height)
                    .write_header()
                    .unwrap(),
            );
            bytes.truncate(33);
            let layers = (0..count)
                .map(|id| TerrainLayer::new(id, format!("Layer {id}"), "/earth.png"))
                .collect();
            let mut entries = EditorTerrains::default();
            let edit = entries
                .creation_edit(
                    "earth.rveterrain".into(),
                    Terrain::new(TerrainDesc::new(layers)).unwrap(),
                    [(
                        "earth.png".into(),
                        if full {
                            crate::terrain_edit::grey_albedo_png().unwrap()
                        } else {
                            bytes
                        },
                    )]
                    .into(),
                )
                .unwrap();
            entries.apply_edit(&edit, true).unwrap();
            load_terrain_maps(
                &Assets::new("unused"),
                entries.by_slot(edit.slot()).unwrap(),
                limit,
            )
        };
        // Only IHDR is present. Neither error should depend on the missing pixel stream.
        assert!(
            probe(4096, 4096, 3, 8192, false)
                .unwrap_err()
                .contains("512 MiB")
        );
        assert!(
            probe(4096, 1, 1, 2048, false)
                .unwrap_err()
                .contains("GPU limit")
        );
        assert!(probe(8, 8, 1, 2048, false).is_err());
        let maps = probe(256, 256, 2, 256, true).unwrap();
        assert_eq!(maps.size, [256; 2]);
        assert_eq!(maps.layers[0].albedo, maps.layers[1].albedo);
    }

    #[test]
    fn failed_png_reload_blocks_compression_of_retained_id_until_retry_publishes() {
        let mut test = TerrainTest::new();
        let key = (test.terrains.registry_id, 0);
        let target = |t: &TerrainTest| {
            t.resources
                .compression_target(key, t.terrains.by_slot(0).unwrap())
        };
        // An unsaved chunk change keeps the manifest and original resource in place.
        test.replace_chunk();
        assert_eq!(target(&test), Some(1));
        restart_terrain_upload(&mut test.publisher, &mut test.resources, key).unwrap();
        assert_eq!(target(&test), None);
        test.publisher.fail_create = true;
        test.sync();
        assert!(test.resources.uploads.is_empty());
        assert_eq!(test.resources[&key].id, 1);
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_some());
        assert_eq!(target(&test), None);
        assert!(!test.resources.needs_redraw());
        test.terrains.iter_mut().next().unwrap().retry_render();
        assert_eq!(target(&test), None);
        test.publisher.fail_create = false;
        test.sync();
        assert_eq!(test.publisher.destroyed, [1]);
        assert_eq!(target(&test), Some(3));
    }

    #[test]
    fn changed_foliage_files_keep_the_old_terrain_until_the_new_one_is_prepared() {
        let mut test = TerrainTest::new();
        let key = *test.resources.keys().next().unwrap();
        assert_eq!(test.resources[&key].id, 1);
        test.publisher.not_ready = true;
        // A second change while the pictures are baked must not lose the first.
        for _ in 0..2 {
            restart_terrain_upload(&mut test.publisher, &mut test.resources, key).unwrap();
            test.sync();
            test.sync();
            assert_eq!(test.resources[&key].id, 1);
            assert!(test.resources.needs_redraw());
            // The prepared assets are kept until then.
            assert!(test.resources.awaits_creation());
            assert!(test.publisher.destroyed.is_empty());
        }
        test.publisher.not_ready = false;
        test.sync();
        assert_eq!(test.resources[&key].id, 2);
        assert_eq!(test.publisher.destroyed, [1]);
        assert!(test.resources.uploads.is_empty());
    }

    #[test]
    fn failed_creation_in_another_scene_never_draws_the_previous_slot() {
        let mut test = TerrainTest::new();
        let mut desc = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
        desc.chunks[0] = ChunkCoord::new(3, 0);
        test.terrains = EditorTerrains::default();
        test.terrains
            .add_loaded("b.rveterrain".into(), Terrain::new(desc).unwrap())
            .unwrap();
        test.publisher.fail_create = true;
        test.sync();
        test.sync();
        let instance = TerrainInstance {
            layer: 31,
            object: ObjectHandle::from_abi(1).unwrap(),
            path: VirtualPath::parse("b.rveterrain").unwrap(),
            position: WorldPoint::default(),
            origin: [0.; 3],
            casts_shadow: true,
        };
        assert_eq!(
            terrain_draws(&test.resources, &test.terrains, &[instance]).count(),
            0
        );
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .render_error()
                .unwrap()
                .contains("create failed")
        );
        assert_eq!(test.publisher.destroyed, [1]);
        assert_eq!(test.publisher.capacities, [49, 49]);
        assert!(!test.resources.needs_redraw());
    }

    #[test]
    fn renamed_terrain_keeps_both_draws_until_retry_succeeds() {
        let mut test = TerrainTest::new();
        let mut instances = [1, 2].map(|object| TerrainInstance {
            layer: 31,
            object: ObjectHandle::from_abi(object).unwrap(),
            path: VirtualPath::parse("a.rveterrain").unwrap(),
            position: WorldPoint::from_meters([object as f32, 0., 0.]),
            origin: [object as f32, 0., 0.],
            casts_shadow: true,
        });
        let draws = |test: &TerrainTest, instances: &[TerrainInstance]| {
            terrain_draws(&test.resources, &test.terrains, instances)
                .map(|(id, _)| id)
                .collect::<Vec<_>>()
        };
        assert_eq!(draws(&test, &instances), [1, 1]);
        for instance in &mut instances {
            instance.path = VirtualPath::parse("b.rveterrain").unwrap();
        }
        test.terrains
            .remap_paths(&crate::asset_refs::PathRemap::new(
                "a.rveterrain",
                "b.rveterrain",
            ))
            .unwrap();
        test.publisher.fail_create = true;
        test.sync();
        assert_eq!(draws(&test, &instances), [1, 1]);
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .render_error()
                .unwrap()
                .contains("create failed")
        );
        assert!(test.publisher.destroyed.is_empty());
        test.publisher.fail_create = false;
        test.sync();
        assert_eq!(test.publisher.capacities, [49, 49]);
        test.terrains.iter_mut().next().unwrap().retry_render();
        test.sync();
        assert_eq!(draws(&test, &instances), [3, 3]);
        assert_eq!(test.publisher.destroyed, [1]);
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
    }

    #[test]
    fn reclaimed_slots_allow_repeated_replacements() {
        let mut test = TerrainTest::new();
        for _ in 0..50 {
            test.replace_chunk();
            assert_eq!(test.publisher.free, 47);
            test.publisher.free += 1;
        }
        assert_eq!(test.publisher.capacities, [49]);
        assert!(test.publisher.destroyed.is_empty());
    }

    #[test]
    fn stroke_publication_clock_preserves_deferred_work_and_commit_bypasses_delay() {
        let mut test = TerrainTest::new();
        let edit = crate::terrain_edit::TerrainEdit::AddChunk {
            slot: 0,
            coord: ChunkCoord::new(1, 0),
        };
        test.terrains.apply_edit(&edit, true).unwrap();
        let initial = test.publisher.groups.len();
        test.sync_at(Some(0), 32);
        assert_eq!(test.publisher.groups.len(), initial);
        test.publisher.free = 0;
        test.sync_at(Some(0), 33);
        assert_eq!(test.publisher.groups.len(), initial);
        test.publisher.free = 16;
        test.sync_at(Some(0), 34);
        assert_eq!(test.publisher.groups.len(), initial + 1);
        test.terrains.apply_edit(&edit, false).unwrap();
        test.sync_at(Some(0), 66);
        assert_eq!(test.publisher.groups.len(), initial + 1);
        test.sync_at(Some(0), 67);
        assert_eq!(test.publisher.groups.len(), initial + 2);
        test.terrains.apply_edit(&edit, true).unwrap();
        test.sync_at(None, 68); // Commit flushes the pending revision on the next frame.
        assert_eq!(test.publisher.groups.len(), initial + 3);
        test.terrains.apply_edit(&edit, false).unwrap();
        test.sync_at(None, 69);
        assert_eq!(test.publisher.groups.len(), initial + 4);
        assert!(test.publisher.groups.iter().all(|&n| n <= 16));
        assert_eq!(test.publisher.capacities, [49]);
    }

    #[test]
    fn foliage_stroke_undo_redo_upload_one_chunk_and_type_edits_recreate() {
        use crate::terrain_edit::TerrainEdit;
        let mut test = TerrainTest::new();
        test.terrains
            .apply_edit(
                &TerrainEdit::AddChunk {
                    slot: 0,
                    coord: ChunkCoord::new(1, 0),
                },
                true,
            )
            .unwrap();
        let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
        let mut after = before.clone();
        after
            .foliage_types
            .push(engine_terrain::TerrainFoliageType::new(0, "Grass"));
        let schema = TerrainEdit::SetManifest {
            slot: 0,
            before,
            after,
        };
        test.terrains.apply_edit(&schema, true).unwrap();
        test.sync();
        let creates = test.publisher.capacities.len();
        let before = test.terrains.by_slot(0).unwrap().terrain().clone();
        let mut after = before.clone();
        after
            .set_foliage(
                255,
                5,
                engine_terrain::FoliageCell {
                    type_id: 0,
                    density: 200,
                },
            )
            .unwrap();
        let coord = ChunkCoord::new(0, 0);
        let mut changes = crate::terrain_brush::Changes::default();
        changes
            .foliage
            .insert(coord, engine_terrain::GridRect::new(255, 5, 256, 6));
        let stroke = TerrainEdit::Stroke {
            slot: 0,
            before: vec![(coord, before.chunk(coord).unwrap().encode().unwrap())],
            after: vec![(coord, after.chunk(coord).unwrap().encode().unwrap())],
            changes,
        };
        test.publisher.groups.clear();
        for forward in [true, false, true] {
            test.terrains.apply_edit(&stroke, forward).unwrap();
            test.sync();
            assert_eq!(
                test.publisher.uploaded[&[0, 0]].foliage[5 * 256 + 255],
                if forward { [0, 200] } else { [255, 0] }
            );
            test.publisher.free += 1;
        }
        assert_eq!(test.publisher.groups, [1, 1, 1]);
        assert_eq!(test.publisher.capacities.len(), creates);
        let before = test.terrains.by_slot(0).unwrap().terrain().desc().clone();
        let mut after = before.clone();
        after.foliage_types[0].density = 2.;
        after.foliage_types[0].kind = Some(engine_terrain::TerrainFoliageKind::Card);
        after.foliage_types[0].texture = Some("/textures/changed-grass.png".into());
        test.terrains
            .apply_edit(
                &TerrainEdit::SetManifest {
                    slot: 0,
                    before,
                    after,
                },
                true,
            )
            .unwrap();
        test.sync();
        assert_eq!(test.publisher.capacities.len(), creates + 1);
    }

    #[test]
    fn deferred_brush_and_undo_publish_latest_cpu_data() {
        let mut test = TerrainTest::new();
        let coord = ChunkCoord::new(0, 0);
        let before = test.terrains.by_slot(0).unwrap().terrain().clone();
        let mut after = before.clone();
        after.set_height_q(10, 10, 200).unwrap();
        let mut changes = crate::terrain_brush::Changes::default();
        changes
            .heights
            .insert(coord, engine_terrain::GridRect::new(10, 10, 11, 11));
        let edit = crate::terrain_edit::TerrainEdit::Stroke {
            slot: 0,
            before: vec![(coord, before.chunk(coord).unwrap().encode().unwrap())],
            after: vec![(coord, after.chunk(coord).unwrap().encode().unwrap())],
            changes,
        };
        test.publisher.free = 0;
        test.terrains.apply_edit(&edit, true).unwrap();
        for _ in 0..3 {
            test.sync();
        }
        test.terrains.apply_edit(&edit, false).unwrap();
        test.sync();
        test.terrains.apply_edit(&edit, true).unwrap();
        test.sync();
        test.publisher.free = 16;
        test.sync();
        assert_eq!(
            test.publisher.uploaded[&[0, 0]],
            terrain_chunk_data(&after, coord).unwrap()
        );
        assert_eq!(test.publisher.capacities, [49]);
        assert!(test.publisher.destroyed.is_empty());
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .brush_changes()
                .heights
                .is_empty()
        );
    }

    #[test]
    fn topology_recreates_when_live_chunks_leave_no_room_for_the_group() {
        let mut test = TerrainTest::new();
        test.resources
            .get_mut(&(test.terrains.registry_id, 0))
            .unwrap()
            .capacity = 2;
        test.publisher.free = 0;
        test.terrains
            .apply_edit(
                &crate::terrain_edit::TerrainEdit::AddChunk {
                    slot: 0,
                    coord: ChunkCoord::new(1, 0),
                },
                true,
            )
            .unwrap();
        test.sync();
        assert_eq!(test.publisher.capacities, [49, 50]);
        assert_eq!(test.publisher.destroyed, [1]);
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
    }

    #[test]
    fn large_updates_publish_in_successive_frames() {
        let mut test = TerrainTest::new();
        for x in 1..=20 {
            test.terrains
                .apply_edit(
                    &crate::terrain_edit::TerrainEdit::AddChunk {
                        slot: 0,
                        coord: ChunkCoord::new(x, 0),
                    },
                    true,
                )
                .unwrap();
        }
        test.sync();
        assert_eq!(test.publisher.groups, [1, 16]);
        assert!(
            !test
                .terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
        test.sync();
        assert_eq!(test.publisher.groups, [1, 16, 5]);
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
        test.sync();
        assert_eq!(test.publisher.groups, [1, 16, 5]);
        assert_eq!(test.publisher.capacities, [49]);
    }

    #[test]
    fn large_stroke_groups_obey_clock_and_commit_drains_remaining_work() {
        let mut test = TerrainTest::new();
        test.resources
            .get_mut(&(test.terrains.registry_id, 0))
            .unwrap()
            .capacity = 100;
        test.publisher.free = 100;
        for x in 1..=36 {
            test.terrains
                .apply_edit(
                    &crate::terrain_edit::TerrainEdit::AddChunk {
                        slot: 0,
                        coord: ChunkCoord::new(x, 0),
                    },
                    true,
                )
                .unwrap();
        }
        test.sync_at(Some(0), 33);
        assert_eq!(test.publisher.groups, [1, 16]);
        test.sync_at(Some(0), 65);
        assert_eq!(test.publisher.groups, [1, 16]);
        test.sync_at(Some(0), 66);
        assert_eq!(test.publisher.groups, [1, 16, 16]);
        test.sync_at(None, 67);
        assert_eq!(test.publisher.groups, [1, 16, 16, 5]);
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
        assert_eq!(test.publisher.capacities, [49]);
    }

    #[test]
    fn deferred_changes_and_undo_are_published_on_retry() {
        let mut test = TerrainTest::new();
        test.publisher.free = 0;
        let edit = crate::terrain_edit::TerrainEdit::AddChunk {
            slot: 0,
            coord: ChunkCoord::new(1, 0),
        };
        test.terrains.apply_edit(&edit, true).unwrap();
        test.sync();
        test.sync();
        test.terrains.apply_edit(&edit, false).unwrap();
        test.sync();
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
        test.publisher.free = 16;
        test.sync();
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
        assert_eq!(
            test.resources[&(test.terrains.registry_id, 0)].chunks.len(),
            1
        );
        assert!(test.publisher.destroyed.is_empty());
    }

    #[test]
    fn permanent_spare_capacity_splits_publication_across_frames() {
        let mut test = TerrainTest::new();
        for x in 1..8 {
            test.terrains
                .apply_edit(
                    &crate::terrain_edit::TerrainEdit::AddChunk {
                        slot: 0,
                        coord: ChunkCoord::new(x, 0),
                    },
                    true,
                )
                .unwrap();
        }
        test.sync();
        let mut changes = crate::terrain_brush::Changes::default();
        for x in 0..8 {
            changes.heights.insert(
                ChunkCoord::new(x, 0),
                engine_terrain::GridRect::new(0, 0, 257, 257),
            );
        }
        test.terrains
            .apply_edit(
                &crate::terrain_edit::TerrainEdit::Stroke {
                    slot: 0,
                    before: vec![],
                    after: vec![],
                    changes,
                },
                true,
            )
            .unwrap();
        test.publisher.groups.clear();
        test.resources
            .get_mut(&(test.terrains.registry_id, 0))
            .unwrap()
            .capacity = 12;
        for _ in 0..3 {
            test.publisher.free = 4;
            test.sync();
        }
        let gpu = &test.resources[&(test.terrains.registry_id, 0)];
        assert!(gpu.pending.is_empty());
        assert_eq!(gpu.revision, test.terrains.by_slot(0).unwrap().revision());
        assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
        assert!(test.publisher.groups.iter().all(|size| *size <= 4));
        assert_eq!(test.publisher.capacities.len(), 1);
    }

    #[test]
    fn publication_above_1008_chunks_makes_finite_progress() {
        let mut remaining = 16;
        for _frame in 0..4 {
            remaining -= terrain_batch_limit(1024, 1020).min(remaining);
        }
        assert_eq!(remaining, 0);
        assert_eq!(terrain_batch_limit(1024, 1024), 0);
    }

    #[test]
    fn no_permanent_spare_capacity_reports_render_error() {
        let mut test = TerrainTest::new();
        test.resources
            .get_mut(&(test.terrains.registry_id, 0))
            .unwrap()
            .capacity = 1;
        test.replace_chunk();
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .render_error()
                .unwrap()
                .contains("no GPU chunk capacity")
        );
    }

    #[test]
    fn exhausted_slots_defer_and_retry_without_user_action() {
        let mut test = TerrainTest::new();
        test.publisher.free = 0;
        let previous = test.resources[&(test.terrains.registry_id, 0)].revision;
        for _ in 0..3 {
            test.replace_chunk();
            assert!(test.terrains.by_slot(0).unwrap().render_error().is_none());
            assert_eq!(
                test.resources[&(test.terrains.registry_id, 0)].revision,
                previous
            );
        }
        test.publisher.free = 16;
        test.sync();
        assert_eq!(test.publisher.capacities, [49]);
        assert!(test.publisher.destroyed.is_empty());
        assert!(
            test.terrains
                .by_slot(0)
                .unwrap()
                .changed_chunks()
                .is_empty()
        );
        assert_eq!(terrain_capacity(503), 1024);
        assert_eq!(terrain_capacity(LEGACY_GPU_SLOTS), 1024);
    }
}
