//! Acoustic geometry model: shape triangulation, acoustic groups and the static-mesh plan that
//! the `rve-acoustics` thread applies between simulation runs.

use engine_scene::{
    AcousticMaterialAsset, AcousticShapeComponent, AcousticShapeKind, AcousticShapeRole,
    ObjectHandle, World, WorldPosition,
};
use std::collections::{HashMap, HashSet, VecDeque};

use crate::acoustic_bake::{AcousticBakeInputs, AcousticBakeStateKey};
use crate::mixer::{offset_from, world_origin};

/// Default `[audio] acoustic_group_margin`: distance around a group's shapes, in meters, inside
/// which an `auto` group switches to its detail shapes.
pub const DEFAULT_ACOUSTIC_GROUP_MARGIN: f32 = 2.0;
/// Maximum number of explicitly selected acoustic group modes retained without a scene reset.
pub(crate) const MAX_ACOUSTIC_GROUP_MODES: usize = 4096;
/// Extra distance the listener must move out of an `auto` group before it returns to proxy.
pub const ACOUSTIC_GROUP_HYSTERESIS: f32 = 0.5;
/// Sphere tessellation: latitude rings and longitude segments.
const SPHERE_RINGS: usize = 8;
const SPHERE_SEGMENTS: usize = 12;

/// A local origin serves positions this close to it on every axis, in meters. `f32` keeps such
/// coordinates within a tenth of a millimeter.
pub(crate) const ORIGIN_REACH: f64 = 1024.0;

/// Local origin of Steam Audio coordinates: the centre of a world sector.
pub(crate) type AcousticOrigin = [i32; 3];

pub(crate) fn origin_position(origin: AcousticOrigin) -> WorldPosition {
    WorldPosition::from_parts(origin, [0.0; 3]).expect("a sector centre is a valid position")
}

pub(crate) fn origin_reaches(origin: AcousticOrigin, position: WorldPosition) -> bool {
    position
        .relative_to(origin_position(origin))
        .iter()
        .all(|distance| distance.abs() <= ORIGIN_REACH)
}

/// Exact object-to-world placement of an acoustic component.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticPlacement {
    pub position: WorldPosition,
    /// World directions of the local axes, with scale.
    pub basis: [[f32; 3]; 3],
}

impl AcousticPlacement {
    /// Reads a column-major matrix; `None` when it is not finite or lies outside the world.
    pub fn from_matrix(matrix: [f32; 16]) -> Option<Self> {
        let column = |index: usize| std::array::from_fn(|row| matrix[index * 4 + row]);
        let position: [f32; 3] = column(3);
        matrix.iter().all(|value| value.is_finite()).then_some(())?;
        Some(Self {
            position: WorldPosition::from_meters(position.map(f64::from))?,
            basis: [column(0), column(1), column(2)],
        })
    }

    /// Placement of a scene object by its last recalculated transform.
    pub(crate) fn of(world: &World, object: ObjectHandle) -> Option<Self> {
        let placement = Self::from_matrix(world.world_matrix(object)?.to_cols_array())?;
        Some(Self {
            position: world
                .exact_world_position(object)
                .unwrap_or(placement.position),
            ..placement
        })
    }

    /// Column-major object matrix in coordinates relative to `origin`.
    pub(crate) fn matrix(&self, origin: WorldPosition) -> [f32; 16] {
        let translation = offset_from(self.position, origin);
        std::array::from_fn(|index| match (index / 4, index % 4) {
            (3, 3) => 1.0,
            (_, 3) => 0.0,
            (3, row) => translation[row],
            (column, row) => self.basis[column][row],
        })
    }
}

/// Which shapes of an acoustic group take part in the simulation.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AcousticGroupMode {
    /// Detail while the listener is inside the group's bounds, otherwise proxy.
    #[default]
    Auto,
    Detail,
    Proxy,
    /// No shapes of the group are simulated.
    Off,
}

/// One acoustic shape with its world transform, as sent to the audio thread.
#[derive(Clone, Debug, PartialEq)]
pub struct AcousticShapeInstance {
    pub object: ObjectHandle,
    /// Stable id of the prefab instance root that scopes the shape's group name; `None` is the
    /// scene scope.
    pub instance: Option<String>,
    pub shape: AcousticShapeComponent,
    pub placement: AcousticPlacement,
}

/// Acoustic group identity: the group name inside a prefab instance or the scene.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct AcousticGroupKey {
    pub instance: Option<String>,
    pub name: String,
}

/// One static mesh of the acoustic scene.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum MeshKey {
    /// All shapes of one role inside one group.
    Group(AcousticGroupKey, Role),
    /// A shape without a group: always active, rebuilt on its own.
    Object(ObjectHandle),
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(crate) enum Role {
    Detail,
    Proxy,
}

/// Triangulated mesh with one material per triangle.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct MeshData {
    pub vertices: Vec<[f32; 3]>,
    pub triangles: Vec<[i32; 3]>,
    pub material_indices: Vec<i32>,
    pub materials: Vec<AcousticMaterialAsset>,
}

/// Mesh changes for one step between simulation runs.
#[derive(Debug, Default)]
pub(crate) struct MeshPlan {
    pub remove: Vec<MeshKey>,
    pub create: Vec<(MeshKey, MeshData)>,
}

impl MeshPlan {
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.create.is_empty()
    }
}

struct GroupState {
    mode: AcousticGroupMode,
    /// Current `auto` choice, kept between updates for hysteresis.
    auto_detail: bool,
}

/// Shapes, group modes and the set of meshes currently built in the simulator.
pub(crate) struct AcousticModel {
    margin: f32,
    shapes: HashMap<ObjectHandle, (AcousticShapeInstance, AcousticMaterialAsset)>,
    groups: HashMap<AcousticGroupKey, GroupState>,
    group_mode_order: VecDeque<AcousticGroupKey>,
    /// Origin of mesh and bounds coordinates.
    origin: AcousticOrigin,
    /// Bounds of each group's shapes relative to the origin, computed when the shapes or the
    /// origin change.
    bounds: HashMap<AcousticGroupKey, ([f32; 3], [f32; 3])>,
    /// Built meshes and the shapes they were built from.
    built: HashMap<MeshKey, Vec<ObjectHandle>>,
    /// Meshes whose shapes changed since they were built.
    dirty: HashSet<MeshKey>,
    listener: WorldPosition,
}

impl AcousticModel {
    pub fn new(margin: f32) -> Self {
        Self {
            margin: if margin.is_finite() && margin >= 0.0 {
                margin
            } else {
                DEFAULT_ACOUSTIC_GROUP_MARGIN
            },
            shapes: HashMap::new(),
            groups: HashMap::new(),
            group_mode_order: VecDeque::new(),
            origin: [0; 3],
            bounds: HashMap::new(),
            built: HashMap::new(),
            dirty: HashSet::new(),
            listener: world_origin(),
        }
    }

    /// Replaces the shape set; changed, moved, added and removed shapes mark their meshes.
    pub fn set_shapes(
        &mut self,
        shapes: Vec<AcousticShapeInstance>,
        mut material: impl FnMut(&str) -> AcousticMaterialAsset,
    ) {
        let mut next = HashMap::with_capacity(shapes.len());
        for shape in shapes {
            let asset = shape
                .shape
                .material
                .as_ref()
                .map_or_else(AcousticMaterialAsset::default, |path| {
                    material(path.as_str())
                });
            next.insert(shape.object, (shape, asset));
        }
        for (object, entry) in &self.shapes {
            if next.get(object) != Some(entry) {
                self.dirty.insert(mesh_key(&entry.0));
            }
        }
        for (object, entry) in &next {
            if self.shapes.get(object) != Some(entry) {
                self.dirty.insert(mesh_key(&entry.0));
            }
        }
        self.shapes = next;
        self.update_bounds();
        let bounds = &self.bounds;
        self.groups
            .retain(|key, state| bounds.contains_key(key) || state.mode != AcousticGroupMode::Auto);
    }

    pub fn origin(&self) -> AcousticOrigin {
        self.origin
    }

    /// Moves the coordinate origin: the next plan builds every active mesh again.
    pub fn set_origin(&mut self, origin: AcousticOrigin) {
        if self.origin == origin {
            return;
        }
        self.origin = origin;
        self.update_bounds();
        self.dirty
            .extend(self.shapes.values().map(|(shape, _)| mesh_key(shape)));
    }

    fn update_bounds(&mut self) {
        let origin = origin_position(self.origin);
        self.bounds.clear();
        for (shape, _) in self.shapes.values() {
            if let Some(key) = group_key(shape) {
                let (min, max) = shape_bounds(shape, origin);
                let entry = self.bounds.entry(key).or_insert((min, max));
                for axis in 0..3 {
                    entry.0[axis] = entry.0[axis].min(min[axis]);
                    entry.1[axis] = entry.1[axis].max(max[axis]);
                }
            }
        }
    }

    /// Sets a group's mode; unknown groups keep the mode until their shapes appear.
    pub fn set_group_mode(&mut self, key: AcousticGroupKey, mode: AcousticGroupMode) {
        if mode == AcousticGroupMode::Auto {
            self.group_mode_order.retain(|existing| existing != &key);
            if self.bounds.contains_key(&key) {
                if let Some(state) = self.groups.get_mut(&key) {
                    state.mode = AcousticGroupMode::Auto;
                }
            } else {
                self.groups.remove(&key);
            }
            return;
        }

        let already_explicit = self
            .groups
            .get(&key)
            .is_some_and(|state| state.mode != AcousticGroupMode::Auto);
        if !already_explicit {
            if self.group_mode_order.len() == MAX_ACOUSTIC_GROUP_MODES {
                let oldest = self
                    .group_mode_order
                    .pop_front()
                    .expect("group mode order is at the limit");
                if self.bounds.contains_key(&oldest) {
                    if let Some(state) = self.groups.get_mut(&oldest) {
                        state.mode = AcousticGroupMode::Auto;
                    }
                } else {
                    self.groups.remove(&oldest);
                }
            }
            self.group_mode_order.push_back(key.clone());
        }
        self.groups
            .entry(key)
            .or_insert(GroupState {
                mode,
                auto_detail: false,
            })
            .mode = mode;
    }

    /// Returns every group to `auto`; the next plan switches their meshes accordingly.
    pub fn clear_group_modes(&mut self) {
        self.groups.clear();
        self.group_mode_order.clear();
    }

    /// Forgets built meshes so the next plan creates every active mesh for a new simulator.
    pub fn rebuild_all(&mut self) {
        self.built.clear();
        self.dirty.clear();
    }

    pub fn set_listener(&mut self, position: WorldPosition) {
        self.listener = position;
    }

    pub(crate) fn margin(&self) -> f32 {
        self.margin
    }

    /// Computes which meshes must be removed and (re)created to match the current state.
    pub fn plan(&mut self) -> MeshPlan {
        let mut members: HashMap<MeshKey, Vec<ObjectHandle>> = HashMap::new();
        let origin = origin_position(self.origin);
        let listener = offset_from(self.listener, origin);
        for (key, (min, max)) in &self.bounds {
            let state = self.groups.entry(key.clone()).or_insert(GroupState {
                mode: AcousticGroupMode::Auto,
                auto_detail: false,
            });
            let margin = if state.auto_detail {
                self.margin + ACOUSTIC_GROUP_HYSTERESIS
            } else {
                self.margin
            };
            state.auto_detail = (0..3).all(|axis| {
                listener[axis] >= min[axis] - margin && listener[axis] <= max[axis] + margin
            });
        }
        for (object, (shape, _)) in &self.shapes {
            let key = mesh_key(shape);
            let active = match &key {
                MeshKey::Object(_) => true,
                MeshKey::Group(group, role) => {
                    let state = &self.groups[group];
                    let wanted = match state.mode {
                        AcousticGroupMode::Off => None,
                        AcousticGroupMode::Detail => Some(Role::Detail),
                        AcousticGroupMode::Proxy => Some(Role::Proxy),
                        AcousticGroupMode::Auto if state.auto_detail => Some(Role::Detail),
                        AcousticGroupMode::Auto => Some(Role::Proxy),
                    };
                    wanted == Some(*role)
                }
            };
            if active {
                members.entry(key).or_default().push(*object);
            }
        }

        let mut plan = MeshPlan::default();
        let built = std::mem::take(&mut self.built);
        for (key, objects) in built {
            match members.get(&key) {
                Some(_) if !self.dirty.contains(&key) => {
                    self.built.insert(key, objects);
                }
                _ => plan.remove.push(key),
            }
        }
        for (key, mut objects) in members {
            if self.built.contains_key(&key) {
                continue;
            }
            objects.sort_by_key(|object| object.to_abi());
            let mut mesh = MeshData::default();
            for object in &objects {
                let (shape, material) = &self.shapes[object];
                append_shape(&mut mesh, shape, *material, origin);
            }
            self.built.insert(key.clone(), objects);
            plan.create.push((key, mesh));
        }
        self.dirty.clear();
        plan
    }

    pub(crate) fn baked_state_key(&self) -> Option<AcousticBakeStateKey> {
        if self
            .groups
            .values()
            .any(|state| state.mode != AcousticGroupMode::Auto)
        {
            return None;
        }
        Some(AcousticBakeStateKey::from_group_roles(
            self.bounds.keys().map(|key| {
                (
                    key.instance.clone(),
                    key.name.clone(),
                    if self.groups.get(key).is_some_and(|state| state.auto_detail) {
                        AcousticShapeRole::Detail
                    } else {
                        AcousticShapeRole::Proxy
                    },
                )
            }),
        ))
    }

    pub(crate) fn bake_shapes(&self) -> Vec<crate::acoustic_bake::AcousticBakeShape> {
        self.shapes
            .values()
            .map(
                |(geometry, material)| crate::acoustic_bake::AcousticBakeShape {
                    geometry: geometry.clone(),
                    material: *material,
                },
            )
            .collect()
    }
}

fn group_key(shape: &AcousticShapeInstance) -> Option<AcousticGroupKey> {
    (!shape.shape.group.is_empty()).then(|| AcousticGroupKey {
        instance: shape.instance.clone(),
        name: shape.shape.group.clone(),
    })
}

fn mesh_key(shape: &AcousticShapeInstance) -> MeshKey {
    match group_key(shape) {
        Some(group) => {
            let role = match shape.shape.role.unwrap_or_default() {
                AcousticShapeRole::Detail => Role::Detail,
                AcousticShapeRole::Proxy => Role::Proxy,
            };
            MeshKey::Group(group, role)
        }
        None => MeshKey::Object(shape.object),
    }
}

fn shape_bounds(shape: &AcousticShapeInstance, origin: WorldPosition) -> ([f32; 3], [f32; 3]) {
    let mut min = [f32::INFINITY; 3];
    let mut max = [f32::NEG_INFINITY; 3];
    for vertex in triangulate(&shape.shape, &shape.placement.matrix(origin)).0 {
        for axis in 0..3 {
            min[axis] = min[axis].min(vertex[axis]);
            max[axis] = max[axis].max(vertex[axis]);
        }
    }
    (min, max)
}

fn append_shape(
    mesh: &mut MeshData,
    shape: &AcousticShapeInstance,
    material: AcousticMaterialAsset,
    origin: WorldPosition,
) {
    let (vertices, triangles) = triangulate(&shape.shape, &shape.placement.matrix(origin));
    let base = mesh.vertices.len() as i32;
    let material_index = match mesh.materials.iter().position(|known| *known == material) {
        Some(index) => index,
        None => {
            mesh.materials.push(material);
            mesh.materials.len() - 1
        }
    } as i32;
    mesh.vertices.extend(vertices);
    for triangle in triangles {
        mesh.triangles.push(triangle.map(|index| index + base));
        mesh.material_indices.push(material_index);
    }
}

pub(crate) fn bake_group_bounds(
    shapes: &[crate::acoustic_bake::AcousticBakeShape],
    origin: AcousticOrigin,
) -> HashMap<AcousticGroupKey, ([f32; 3], [f32; 3])> {
    let origin = origin_position(origin);
    let mut bounds = HashMap::new();
    for shape in shapes {
        let Some(key) = group_key(&shape.geometry) else {
            continue;
        };
        let (min, max) = shape_bounds(&shape.geometry, origin);
        let entry = bounds.entry(key).or_insert((min, max));
        for axis in 0..3 {
            entry.0[axis] = entry.0[axis].min(min[axis]);
            entry.1[axis] = entry.1[axis].max(max[axis]);
        }
    }
    bounds
}

/// Produces the static meshes for one explicit detail/proxy choice per group.
pub(crate) fn bake_meshes(
    inputs: &AcousticBakeInputs,
    roles: &HashMap<AcousticGroupKey, AcousticShapeRole>,
    origin: AcousticOrigin,
) -> Vec<MeshData> {
    let origin = origin_position(origin);
    let mut meshes: HashMap<MeshKey, Vec<&crate::acoustic_bake::AcousticBakeShape>> =
        HashMap::new();
    for shape in &inputs.shapes {
        let key = match group_key(&shape.geometry) {
            None => mesh_key(&shape.geometry),
            Some(group) => {
                if roles.get(&group) != Some(&shape.geometry.shape.role.unwrap_or_default()) {
                    continue;
                }
                mesh_key(&shape.geometry)
            }
        };
        meshes.entry(key).or_default().push(shape);
    }
    let mut meshes = meshes.into_iter().collect::<Vec<_>>();
    meshes.sort_by_key(|(key, _)| mesh_sort_key(key));
    meshes
        .into_iter()
        .map(|(_, mut shapes)| {
            shapes.sort_by_key(|shape| shape.geometry.object.to_abi());
            let mut mesh = MeshData::default();
            for shape in shapes {
                append_shape(&mut mesh, &shape.geometry, shape.material, origin);
            }
            mesh
        })
        .collect()
}

fn mesh_sort_key(key: &MeshKey) -> (u8, Option<String>, String, u8) {
    match key {
        MeshKey::Group(group, role) => (
            0,
            group.instance.clone(),
            group.name.clone(),
            match role {
                Role::Detail => 1,
                Role::Proxy => 2,
            },
        ),
        MeshKey::Object(object) => (
            1,
            Some(object.to_abi().unwrap_or_default().to_string()),
            String::new(),
            0,
        ),
    }
}

/// Triangulates a shape in the space of `transform`. Box: 12 triangles; sphere and capsule (Y axis, like the
/// collider): fixed latitude/longitude tessellation. Triangles wind outward.
pub(crate) fn triangulate(
    shape: &AcousticShapeComponent,
    transform: &[f32; 16],
) -> (Vec<[f32; 3]>, Vec<[i32; 3]>) {
    let (local, triangles) = match shape.shape {
        AcousticShapeKind::Box => box_mesh(shape.half_extents),
        AcousticShapeKind::Sphere => round_mesh(shape.radius, 0.0),
        AcousticShapeKind::Capsule => round_mesh(shape.radius, shape.height * 0.5),
    };
    let vertices = local
        .into_iter()
        .map(|point| {
            let point = [
                point[0] + shape.offset[0],
                point[1] + shape.offset[1],
                point[2] + shape.offset[2],
            ];
            std::array::from_fn(|row| {
                transform[row] * point[0]
                    + transform[4 + row] * point[1]
                    + transform[8 + row] * point[2]
                    + transform[12 + row]
            })
        })
        .collect();
    (vertices, triangles)
}

fn box_mesh(half: [f32; 3]) -> (Vec<[f32; 3]>, Vec<[i32; 3]>) {
    let vertices = (0..8)
        .map(|corner| {
            std::array::from_fn(|axis| {
                if corner & (1 << axis) != 0 {
                    half[axis]
                } else {
                    -half[axis]
                }
            })
        })
        .collect();
    // Corner index bits: x = 1, y = 2, z = 4.
    let triangles = vec![
        [0, 4, 6],
        [0, 6, 2],
        [1, 3, 7],
        [1, 7, 5],
        [0, 1, 5],
        [0, 5, 4],
        [2, 6, 7],
        [2, 7, 3],
        [0, 2, 3],
        [0, 3, 1],
        [4, 5, 7],
        [4, 7, 6],
    ];
    (vertices, triangles)
}

/// Sphere (`half_height = 0`) or capsule: hemispheres split apart by `half_height` along Y.
fn round_mesh(radius: f32, half_height: f32) -> (Vec<[f32; 3]>, Vec<[i32; 3]>) {
    let mut vertices = vec![[0.0, radius + half_height, 0.0]];
    for ring in 1..SPHERE_RINGS {
        let polar = std::f32::consts::PI * ring as f32 / SPHERE_RINGS as f32;
        let (sin, cos) = polar.sin_cos();
        let shift = if ring * 2 <= SPHERE_RINGS {
            half_height
        } else {
            -half_height
        };
        for segment in 0..SPHERE_SEGMENTS {
            let azimuth = std::f32::consts::TAU * segment as f32 / SPHERE_SEGMENTS as f32;
            vertices.push([
                radius * sin * azimuth.cos(),
                radius * cos + shift,
                radius * sin * azimuth.sin(),
            ]);
        }
        // The equator ring is duplicated for a capsule to form its cylinder.
        if ring * 2 == SPHERE_RINGS && half_height > 0.0 {
            for segment in 0..SPHERE_SEGMENTS {
                let azimuth = std::f32::consts::TAU * segment as f32 / SPHERE_SEGMENTS as f32;
                vertices.push([radius * azimuth.cos(), -half_height, radius * azimuth.sin()]);
            }
        }
    }
    let bottom = vertices.len() as i32;
    vertices.push([0.0, -radius - half_height, 0.0]);
    let rings = (vertices.len() - 2) / SPHERE_SEGMENTS;
    let ring_start = |ring: usize| 1 + (ring * SPHERE_SEGMENTS) as i32;
    let next = |segment: usize| ((segment + 1) % SPHERE_SEGMENTS) as i32;
    let mut triangles = Vec::new();
    for segment in 0..SPHERE_SEGMENTS {
        triangles.push([
            0,
            ring_start(0) + next(segment),
            ring_start(0) + segment as i32,
        ]);
        let last = ring_start(rings - 1);
        triangles.push([bottom, last + segment as i32, last + next(segment)]);
    }
    for ring in 0..rings - 1 {
        let (upper, lower) = (ring_start(ring), ring_start(ring + 1));
        for segment in 0..SPHERE_SEGMENTS {
            let (a, b) = (segment as i32, next(segment));
            triangles.push([upper + a, upper + b, lower + b]);
            triangles.push([upper + a, lower + b, lower + a]);
        }
    }
    (vertices, triangles)
}

#[cfg(test)]
pub(crate) mod tests;
