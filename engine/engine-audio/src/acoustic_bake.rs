//! Probe-based reverb baking and the `.rveacoustics` sidecar format.

use crate::acoustic::REVERB_DURATION_SECONDS;
use crate::acoustic_scene::{
    AcousticGroupKey, AcousticOrigin, AcousticPlacement, AcousticShapeInstance, bake_group_bounds,
    origin_reaches,
};
use crate::mixer::offset_from;
use engine_scene::{
    AcousticMaterialAsset, AcousticProbesComponent, AcousticShapeKind, AcousticShapeRole,
    ObjectHandle, World, WorldPosition, acoustic_probes_problem, acoustic_shape_problem,
};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

pub const ACOUSTIC_BAKE_FORMAT_VERSION: u32 = 2;
pub const MAX_ACOUSTIC_BAKE_STATES: usize = 8;
const MAGIC: &[u8; 8] = b"RVEACST\0";
pub(crate) const MAX_FILE_BYTES: usize = 1024 * 1024 * 1024;
const MAX_BATCHES: usize = 65_536;
const BAKE_RAYS: u32 = 4096;
const BAKE_DIFFUSE_SAMPLES: u32 = 32;
const BAKE_BOUNCES: u32 = 16;
const BAKE_ORDER: u32 = 1;
const BAKE_THREADS: u32 = 2;
const BAKE_RAY_BATCH_SIZE: u32 = 1;
const BAKE_BATCH_SIZE: u32 = 1;
const BAKE_IRRADIANCE_MIN_DISTANCE: f32 = 1.0;
const BAKE_GROUP_MARGIN_HYSTERESIS: f32 = crate::acoustic_scene::ACOUSTIC_GROUP_HYSTERESIS;
static TEMP_FILE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq)]
pub struct AcousticBakeShape {
    pub geometry: AcousticShapeInstance,
    pub material: AcousticMaterialAsset,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticBakeProbeVolume {
    pub object: ObjectHandle,
    pub component: AcousticProbesComponent,
    pub placement: AcousticPlacement,
}

impl AcousticBakeProbeVolume {
    pub fn contains(&self, position: WorldPosition) -> bool {
        let [[a, d, g], [b, e, h], [c, f, i]] = self.placement.basis;
        let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
        if !determinant.is_finite() || determinant.abs() <= f32::EPSILON {
            return false;
        }
        let inverse = 1.0 / determinant;
        let [dx, dy, dz] = offset_from(position, self.placement.position);
        let local = [
            ((e * i - f * h) * dx + (c * h - b * i) * dy + (b * f - c * e) * dz) * inverse,
            ((f * g - d * i) * dx + (a * i - c * g) * dy + (c * d - a * f) * dz) * inverse,
            ((d * h - e * g) * dx + (b * g - a * h) * dy + (a * e - b * d) * dz) * inverse,
        ];
        (0..3).all(|axis| local[axis].abs() <= self.component.half_extents[axis])
    }
}

/// Local origin of every volume's probe batches, in input order. The choice depends only on the
/// volume positions, so the baker and the runtime agree on it. Close volumes share an origin.
pub(crate) fn probe_origins(probes: &[AcousticBakeProbeVolume]) -> Vec<AcousticOrigin> {
    let mut order = (0..probes.len()).collect::<Vec<_>>();
    order.sort_by(|&left, &right| {
        let (left_sector, left) = probes[left].placement.position.parts();
        let (right_sector, right) = probes[right].placement.position.parts();
        left_sector.cmp(&right_sector).then_with(|| {
            (0..3)
                .map(|axis| left[axis].total_cmp(&right[axis]))
                .find(|order| order.is_ne())
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    let mut used: Vec<AcousticOrigin> = Vec::new();
    let mut origins = vec![[0; 3]; probes.len()];
    for index in order {
        let position = probes[index].placement.position;
        origins[index] = used
            .iter()
            .copied()
            .find(|origin| origin_reaches(*origin, position))
            .unwrap_or_else(|| {
                used.push(position.parts().0);
                position.parts().0
            });
    }
    origins
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AcousticBakeSettings {
    /// Group bounds expand by this distance when resolving `auto` detail/proxy state.
    pub acoustic_group_margin: f32,
}

impl Default for AcousticBakeSettings {
    fn default() -> Self {
        Self {
            acoustic_group_margin: crate::acoustic_scene::DEFAULT_ACOUSTIC_GROUP_MARGIN,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcousticBakeInputs {
    pub shapes: Vec<AcousticBakeShape>,
    pub probes: Vec<AcousticBakeProbeVolume>,
    pub settings: AcousticBakeSettings,
}

impl AcousticBakeInputs {
    pub fn input_hash(&self) -> [u8; 32] {
        let mut hash = blake3::Hasher::new();
        hash.update(b"RVE acoustic bake inputs\0");
        hash_u32(&mut hash, ACOUSTIC_BAKE_FORMAT_VERSION);
        hash_u32(&mut hash, crate::steam::ffi::STEAMAUDIO_VERSION);
        hash_f32(&mut hash, self.settings.acoustic_group_margin);
        hash_f32(&mut hash, BAKE_GROUP_MARGIN_HYSTERESIS);
        hash_u32(&mut hash, BAKE_RAYS);
        hash_u32(&mut hash, BAKE_DIFFUSE_SAMPLES);
        hash_u32(&mut hash, BAKE_BOUNCES);
        hash_f32(&mut hash, REVERB_DURATION_SECONDS);
        hash_u32(&mut hash, BAKE_ORDER);
        hash_u32(&mut hash, BAKE_THREADS);
        hash_u32(&mut hash, BAKE_RAY_BATCH_SIZE);
        hash_u32(&mut hash, BAKE_BATCH_SIZE);
        hash_f32(&mut hash, BAKE_IRRADIANCE_MIN_DISTANCE);

        let mut shapes = self.shapes.iter().map(shape_bytes).collect::<Vec<_>>();
        shapes.sort_unstable();
        hash_u64(&mut hash, shapes.len() as u64);
        for shape in shapes {
            hash_u64(&mut hash, shape.len() as u64);
            hash.update(&shape);
        }

        let mut probes = self.probes.iter().map(probe_bytes).collect::<Vec<_>>();
        probes.sort_unstable();
        hash_u64(&mut hash, probes.len() as u64);
        for probe in probes {
            hash_u64(&mut hash, probe.len() as u64);
            hash.update(&probe);
        }
        *hash.finalize().as_bytes()
    }

    pub(crate) fn from_resolved(
        shapes: Vec<AcousticBakeShape>,
        probes: Vec<AcousticBakeProbeVolume>,
        settings: AcousticBakeSettings,
    ) -> Self {
        Self {
            shapes,
            probes,
            settings,
        }
    }
}

/// Builds the common bake-input snapshot from the same expanded `World` used at runtime.
/// The callback resolves `.rveacoustic` files to their numeric material values.
pub fn snapshot_acoustic_bake_inputs(
    world: &World,
    settings: AcousticBakeSettings,
    mut load_material: impl FnMut(&str) -> Result<AcousticMaterialAsset, String>,
) -> Result<AcousticBakeInputs, String> {
    if !settings.acoustic_group_margin.is_finite() || settings.acoustic_group_margin < 0.0 {
        return Err("acoustic group margin must be finite and non-negative".to_owned());
    }

    let mut shapes = Vec::new();
    let mut probes = Vec::new();
    for object in world.objects() {
        if world.active_in_hierarchy(object.handle) != Some(true) {
            continue;
        }
        if let Some(shape) = &object.acoustic_shape {
            if let Some(problem) = acoustic_shape_problem(shape) {
                return Err(format!("{}: {problem}", object.id));
            }
            let placement = AcousticPlacement::of(world, object.handle).ok_or_else(|| {
                format!(
                    "{}: acoustic shape transform is not finite or lies outside the world",
                    object.id
                )
            })?;
            let material = match &shape.material {
                Some(path) => load_material(path.as_str())
                    .map_err(|error| format!("{}: {error}", path.as_str()))?,
                None => AcousticMaterialAsset::default(),
            };
            material.validate().map_err(|error| error.to_string())?;
            shapes.push(AcousticBakeShape {
                geometry: AcousticShapeInstance {
                    object: object.handle,
                    instance: world
                        .nearest_prefab_instance(object.handle)
                        .and_then(|instance| world.object(instance))
                        .map(|instance| instance.id.clone()),
                    shape: shape.clone(),
                    placement,
                },
                material,
            });
        }
        if let Some(component) = object.acoustic_probes {
            if let Some(problem) = acoustic_probes_problem(&component) {
                return Err(format!("{}: {problem}", object.id));
            }
            let placement = AcousticPlacement::of(world, object.handle).ok_or_else(|| {
                format!(
                    "{}: acoustic probe transform is not finite or lies outside the world",
                    object.id
                )
            })?;
            probes.push(AcousticBakeProbeVolume {
                object: object.handle,
                component,
                placement,
            });
        }
    }
    Ok(AcousticBakeInputs::from_resolved(shapes, probes, settings))
}

/// Bakes all state batches synchronously. Call this API from an editor or build worker thread.
pub fn bake_acoustics(
    library_path: &Path,
    inputs: &AcousticBakeInputs,
    cancellation: &AcousticBakeCancellation,
    progress: impl FnMut(f32),
) -> Result<BakedAcoustics, String> {
    if cancellation.is_cancelled() {
        return Err("acoustic bake was cancelled".to_owned());
    }
    crate::steam::baker::bake(library_path, inputs, cancellation, progress)
}

/// Validates the Steam Audio 4.8.1 library digest for this build platform without loading it.
pub fn validate_steam_audio_library(path: &Path) -> Result<(), String> {
    crate::steam::loader::validate_library(path)
}

/// Bakes to the scene-adjacent `.rveacoustics` path and publishes only while the input
/// generation remains current.
pub fn bake_acoustics_to_file(
    scene_path: &Path,
    library_path: &Path,
    inputs: &AcousticBakeInputs,
    cancellation: &AcousticBakeCancellation,
    progress: impl FnMut(f32),
    is_current: impl FnMut() -> bool,
) -> Result<bool, String> {
    let output = acoustic_bake_sidecar_path(scene_path)
        .ok_or_else(|| "acoustic bake output requires a .rvescene path".to_owned())?;
    let baked = bake_acoustics(library_path, inputs, cancellation, progress)?;
    write_baked_acoustics_atomic(&output, &baked, is_current)
        .map_err(|error| format!("failed to publish {}: {error}", output.display()))
}

fn shape_bytes(shape: &AcousticBakeShape) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(192);
    let component = &shape.geometry.shape;
    match component.shape {
        AcousticShapeKind::Box => bytes.push(0),
        AcousticShapeKind::Sphere => bytes.push(1),
        AcousticShapeKind::Capsule => bytes.push(2),
    }
    for value in component.half_extents {
        push_f32(&mut bytes, value);
    }
    push_f32(&mut bytes, component.radius);
    push_f32(&mut bytes, component.height);
    for value in component.offset {
        push_f32(&mut bytes, value);
    }
    push_string(&mut bytes, &component.group);
    bytes.push(match component.role {
        None => 0,
        Some(AcousticShapeRole::Detail) => 1,
        Some(AcousticShapeRole::Proxy) => 2,
    });
    if component.group.is_empty() {
        bytes.extend_from_slice(&0_u64.to_le_bytes());
    } else {
        match &shape.geometry.instance {
            Some(instance) => {
                bytes.push(1);
                push_string(&mut bytes, instance);
            }
            None => bytes.push(0),
        }
    }
    push_placement(&mut bytes, &shape.geometry.placement);
    for value in shape.material.absorption {
        push_f32(&mut bytes, value);
    }
    push_f32(&mut bytes, shape.material.scattering);
    for value in shape.material.transmission {
        push_f32(&mut bytes, value);
    }
    bytes
}

fn probe_bytes(probe: &AcousticBakeProbeVolume) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(80);
    for value in probe.component.half_extents {
        push_f32(&mut bytes, value);
    }
    push_f32(&mut bytes, probe.component.spacing);
    push_f32(&mut bytes, probe.component.height);
    push_placement(&mut bytes, &probe.placement);
    bytes
}

/// Exact position parts, so a move that `f32` world coordinates cannot show changes the hash.
fn push_placement(bytes: &mut Vec<u8>, placement: &AcousticPlacement) {
    let (sector, offset) = placement.position.parts();
    for value in sector {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    for value in offset {
        // Negative zero is the same place.
        push_f32(bytes, value + 0.0);
    }
    for value in placement.basis.into_iter().flatten() {
        push_f32(bytes, value);
    }
}

fn push_f32(bytes: &mut Vec<u8>, value: f32) {
    bytes.extend_from_slice(&value.to_bits().to_le_bytes());
}

fn push_string(bytes: &mut Vec<u8>, value: &str) {
    bytes.extend_from_slice(&(value.len() as u64).to_le_bytes());
    bytes.extend_from_slice(value.as_bytes());
}

fn hash_u32(hash: &mut blake3::Hasher, value: u32) {
    hash.update(&value.to_le_bytes());
}

fn hash_f32(hash: &mut blake3::Hasher, value: f32) {
    hash_u32(hash, value.to_bits());
}

fn hash_u64(hash: &mut blake3::Hasher, value: u64) {
    hash.update(&value.to_le_bytes());
}

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct AcousticBakeStateKey([u8; 32]);

impl AcousticBakeStateKey {
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub(crate) fn from_group_roles(
        roles: impl IntoIterator<Item = (Option<String>, String, AcousticShapeRole)>,
    ) -> Self {
        let mut entries = roles
            .into_iter()
            .map(|(instance, name, role)| {
                let mut bytes = Vec::new();
                match instance {
                    Some(instance) => {
                        bytes.push(1);
                        push_string(&mut bytes, &instance);
                    }
                    None => bytes.push(0),
                }
                push_string(&mut bytes, &name);
                bytes.push(match role {
                    AcousticShapeRole::Detail => 1,
                    AcousticShapeRole::Proxy => 2,
                });
                bytes
            })
            .collect::<Vec<_>>();
        entries.sort_unstable();
        let mut hash = blake3::Hasher::new();
        hash.update(b"RVE acoustic geometry state\0");
        hash_u64(&mut hash, entries.len() as u64);
        for entry in entries {
            hash_u64(&mut hash, entry.len() as u64);
            hash.update(&entry);
        }
        Self(*hash.finalize().as_bytes())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BakedProbeBatch {
    pub state_key: AcousticBakeStateKey,
    /// World sector whose centre is the origin of the batch's coordinates.
    pub origin: [i32; 3],
    pub data: Vec<u8>,
}

/// Identifies a batch inside one `.rveacoustics` file: geometry state and coordinate origin.
pub type AcousticBatchId = (AcousticBakeStateKey, [i32; 3]);

impl BakedProbeBatch {
    pub fn id(&self) -> AcousticBatchId {
        (self.state_key, self.origin)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BakedAcoustics {
    input_hash: [u8; 32],
    batches: Vec<BakedProbeBatch>,
}

impl BakedAcoustics {
    pub fn new(input_hash: [u8; 32], batches: Vec<BakedProbeBatch>) -> Result<Self, String> {
        validate_batches(&batches)?;
        Ok(Self {
            input_hash,
            batches,
        })
    }

    pub fn input_hash(&self) -> &[u8; 32] {
        &self.input_hash
    }

    pub fn batches(&self) -> &[BakedProbeBatch] {
        &self.batches
    }

    pub fn batch(&self, id: AcousticBatchId) -> Option<&BakedProbeBatch> {
        self.batches.iter().find(|batch| batch.id() == id)
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        validate_batches(&self.batches)?;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&ACOUSTIC_BAKE_FORMAT_VERSION.to_le_bytes());
        bytes.extend_from_slice(&crate::steam::ffi::STEAMAUDIO_VERSION.to_le_bytes());
        bytes.extend_from_slice(&self.input_hash);
        bytes.extend_from_slice(&(self.batches.len() as u32).to_le_bytes());
        for batch in &self.batches {
            bytes.extend_from_slice(batch.state_key.as_bytes());
            for sector in batch.origin {
                bytes.extend_from_slice(&sector.to_le_bytes());
            }
            bytes.extend_from_slice(&(batch.data.len() as u64).to_le_bytes());
            let mut hash = batch_hasher(
                batch.state_key.as_bytes(),
                batch.origin,
                batch.data.len() as u64,
            );
            hash.update(&batch.data);
            bytes.extend_from_slice(hash.finalize().as_bytes());
            bytes.extend_from_slice(&batch.data);
        }
        if bytes.len() > MAX_FILE_BYTES {
            return Err(".rveacoustics exceeds the supported file size".to_owned());
        }
        Ok(bytes)
    }

    pub fn decode(bytes: &[u8], expected_input_hash: [u8; 32]) -> Result<Self, String> {
        Self::parse(bytes, Some(expected_input_hash))
    }

    /// Validates the container; the caller compares [`Self::input_hash`] when no hash is given.
    pub(crate) fn parse(
        bytes: &[u8],
        expected_input_hash: Option<[u8; 32]>,
    ) -> Result<Self, String> {
        if bytes.len() > MAX_FILE_BYTES {
            return Err(".rveacoustics exceeds the supported file size".to_owned());
        }
        let mut cursor = Cursor::new(bytes);
        if cursor.read(8)? != MAGIC {
            return Err(".rveacoustics has an unknown magic".to_owned());
        }
        if cursor.u32()? != ACOUSTIC_BAKE_FORMAT_VERSION {
            return Err(".rveacoustics format version is not supported".to_owned());
        }
        if cursor.u32()? != crate::steam::ffi::STEAMAUDIO_VERSION {
            return Err(".rveacoustics was baked by a different Steam Audio version".to_owned());
        }
        let input_hash: [u8; 32] = cursor.read(32)?.try_into().expect("fixed header size");
        if expected_input_hash.is_some_and(|expected| expected != input_hash) {
            return Err(".rveacoustics inputs are stale".to_owned());
        }
        let count = cursor.u32()? as usize;
        if count == 0 || count > MAX_BATCHES {
            return Err(".rveacoustics has an invalid probe batch count".to_owned());
        }
        let mut batches = Vec::with_capacity(count);
        for _ in 0..count {
            let state_key = AcousticBakeStateKey::from_bytes(
                cursor.read(32)?.try_into().expect("fixed state key size"),
            );
            let mut origin = [0; 3];
            for sector in &mut origin {
                *sector = cursor.u32()? as i32;
            }
            let data_len = usize::try_from(cursor.u64()?)
                .map_err(|_| ".rveacoustics batch is too large".to_owned())?;
            let digest: [u8; 32] = cursor.read(32)?.try_into().expect("fixed digest size");
            let data = cursor.read(data_len)?.to_vec();
            let mut hash = batch_hasher(state_key.as_bytes(), origin, data_len as u64);
            hash.update(&data);
            if hash.finalize().as_bytes() != &digest {
                return Err(".rveacoustics contains a damaged probe batch".to_owned());
            }
            batches.push(BakedProbeBatch {
                state_key,
                origin,
                data,
            });
        }
        if !cursor.is_empty() {
            return Err(".rveacoustics has trailing data".to_owned());
        }
        validate_batches(&batches)?;
        Ok(Self {
            input_hash,
            batches,
        })
    }
}

/// Digest of a batch: its key, origin and length, then its data. A damaged key or origin would
/// otherwise silently attach the data to another geometry state or place.
fn batch_hasher(state_key: &[u8; 32], origin: [i32; 3], data_len: u64) -> blake3::Hasher {
    let mut hash = blake3::Hasher::new();
    hash.update(state_key);
    for sector in origin {
        hash.update(&sector.to_le_bytes());
    }
    hash_u64(&mut hash, data_len);
    hash
}

fn validate_batches(batches: &[BakedProbeBatch]) -> Result<(), String> {
    if batches.is_empty() || batches.len() > MAX_BATCHES {
        return Err(".rveacoustics must contain a supported number of probe batches".to_owned());
    }
    let mut keys = HashSet::with_capacity(batches.len());
    if batches
        .iter()
        .any(|batch| batch.data.is_empty() || !keys.insert(batch.id()))
    {
        return Err(".rveacoustics contains an empty or duplicate probe batch".to_owned());
    }
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn read(&mut self, count: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(count)
            .ok_or_else(|| ".rveacoustics length overflow".to_owned())?;
        let slice = self
            .bytes
            .get(self.offset..end)
            .ok_or_else(|| ".rveacoustics is truncated".to_owned())?;
        self.offset = end;
        Ok(slice)
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(
            self.read(4)?.try_into().expect("fixed integer size"),
        ))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(
            self.read(8)?.try_into().expect("fixed integer size"),
        ))
    }

    fn is_empty(&self) -> bool {
        self.offset == self.bytes.len()
    }
}

/// Validates the complete container before invoking the supplied native batch loader.
pub fn load_validated_probe_batches<T>(
    bytes: &[u8],
    expected_input_hash: [u8; 32],
    mut load: impl FnMut(&BakedProbeBatch) -> Result<T, String>,
) -> Result<Vec<(AcousticBakeStateKey, T)>, String> {
    let baked = BakedAcoustics::decode(bytes, expected_input_hash)?;
    baked
        .batches
        .iter()
        .map(|batch| Ok((batch.state_key, load(batch)?)))
        .collect()
}

/// Returns the baked batch for the current geometry state and the origin of the probe volume the
/// listener is in. `None` as a key means an explicit group mode the bake does not know.
pub fn select_baked_reverb_state(
    state_key: Option<AcousticBakeStateKey>,
    volume_origin: Option<[i32; 3]>,
    batches: &[BakedProbeBatch],
) -> Option<AcousticBatchId> {
    let id = (state_key?, volume_origin?);
    batches.iter().any(|batch| batch.id() == id).then_some(id)
}

pub(crate) fn group_generated_probes_by_auto_state(
    inputs: &AcousticBakeInputs,
    origin: AcousticOrigin,
    probes: impl IntoIterator<Item = crate::steam::ffi::IPLSphere>,
) -> Result<Vec<(AcousticBakeStateKey, Vec<crate::steam::ffi::IPLSphere>)>, String> {
    let bounds = bake_group_bounds(&inputs.shapes, origin);
    let mut grouped = std::collections::BTreeMap::new();
    for probe in probes {
        let position = [probe.center.x, probe.center.y, probe.center.z];
        let roles = bounds.iter().map(|(key, (min, max))| {
            let margin = inputs.settings.acoustic_group_margin;
            let detail = (0..3).all(|axis| {
                position[axis] >= min[axis] - margin && position[axis] <= max[axis] + margin
            });
            (
                key.clone(),
                if detail {
                    AcousticShapeRole::Detail
                } else {
                    AcousticShapeRole::Proxy
                },
            )
        });
        let key = state_key_from_roles(roles);
        grouped.entry(key).or_insert_with(Vec::new).push(probe);
        if grouped.len() > MAX_ACOUSTIC_BAKE_STATES {
            return Err(format!(
                "acoustic probe volume requires more than {MAX_ACOUSTIC_BAKE_STATES} geometry states; reduce the number of groups around the probes or split the probe volume"
            ));
        }
    }
    if grouped.is_empty() {
        return Err(
            "acoustic probe volumes generated no probes; check floor geometry and spacing"
                .to_owned(),
        );
    }
    Ok(grouped.into_iter().collect())
}

pub(crate) fn group_generated_probe_volumes_by_auto_state(
    inputs: &AcousticBakeInputs,
    origin: AcousticOrigin,
    volumes: impl IntoIterator<Item = Vec<crate::steam::ffi::IPLSphere>>,
) -> Result<Vec<(AcousticBakeStateKey, Vec<crate::steam::ffi::IPLSphere>)>, String> {
    let mut grouped = std::collections::BTreeMap::new();
    for probes in volumes {
        for (key, probes) in group_generated_probes_by_auto_state(inputs, origin, probes)? {
            grouped.entry(key).or_insert_with(Vec::new).extend(probes);
        }
    }
    Ok(grouped.into_iter().collect())
}

fn state_key_from_roles(
    roles: impl IntoIterator<Item = (AcousticGroupKey, AcousticShapeRole)>,
) -> AcousticBakeStateKey {
    AcousticBakeStateKey::from_group_roles(
        roles
            .into_iter()
            .map(|(key, role)| (key.instance, key.name, role)),
    )
}

pub fn acoustic_bake_sidecar_path(scene_path: &Path) -> Option<PathBuf> {
    scene_path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("rvescene"))
        .then(|| scene_path.with_extension("rveacoustics"))
}

/// Whether the file is a complete bake of these inputs. Reads it in small blocks: a bake may take
/// hundreds of megabytes. A missing, damaged or stale file gives `false`.
pub fn baked_acoustics_file_is_current(
    path: &Path,
    expected_input_hash: [u8; 32],
) -> io::Result<bool> {
    let check = || -> io::Result<bool> {
        let file = fs::File::open(path)?;
        let size = file.metadata()?.len();
        verify_baked_acoustics(io::BufReader::new(file), size, expected_input_hash)
    };
    match check() {
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::UnexpectedEof
            ) =>
        {
            Ok(false)
        }
        result => result,
    }
}

/// The checks of [`BakedAcoustics::decode`] without keeping the batches.
fn verify_baked_acoustics(
    mut reader: impl Read,
    size: u64,
    expected_input_hash: [u8; 32],
) -> io::Result<bool> {
    fn array<const N: usize>(reader: &mut impl Read) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        reader.read_exact(&mut bytes)?;
        Ok(bytes)
    }
    if size > MAX_FILE_BYTES as u64
        || &array::<8>(&mut reader)? != MAGIC
        || u32::from_le_bytes(array(&mut reader)?) != ACOUSTIC_BAKE_FORMAT_VERSION
        || u32::from_le_bytes(array(&mut reader)?) != crate::steam::ffi::STEAMAUDIO_VERSION
        || array::<32>(&mut reader)? != expected_input_hash
    {
        return Ok(false);
    }
    let count = u32::from_le_bytes(array(&mut reader)?) as usize;
    if count == 0 || count > MAX_BATCHES {
        return Ok(false);
    }
    let mut ids = HashSet::with_capacity(count);
    for _ in 0..count {
        let key: [u8; 32] = array(&mut reader)?;
        let mut origin = [0; 3];
        for sector in &mut origin {
            *sector = i32::from_le_bytes(array(&mut reader)?);
        }
        let data_len = u64::from_le_bytes(array(&mut reader)?);
        let digest: [u8; 32] = array(&mut reader)?;
        let mut hash = batch_hasher(&key, origin, data_len);
        let read = io::copy(&mut reader.by_ref().take(data_len), &mut hash)?;
        if data_len == 0
            || read != data_len
            || hash.finalize().as_bytes() != &digest
            || !ids.insert((key, origin))
        {
            return Ok(false);
        }
    }
    Ok(reader.read(&mut [0])? == 0)
}

/// Whether the file is a bake of another format version, which must be baked again.
pub fn baked_acoustics_file_is_outdated(path: &Path) -> bool {
    let mut header = [0; 12];
    fs::File::open(path).is_ok_and(|mut file| file.read_exact(&mut header).is_ok())
        && &header[..8] == MAGIC
        && header[8..] != ACOUSTIC_BAKE_FORMAT_VERSION.to_le_bytes()
}

/// Reads a `.rveacoustics` sidecar without allocating more than its supported size.
pub fn read_baked_acoustics_file(path: &Path) -> io::Result<Vec<u8>> {
    read_limited(fs::File::open(path)?, MAX_FILE_BYTES)
}

fn read_limited(reader: impl Read, max_bytes: usize) -> io::Result<Vec<u8>> {
    let read_limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    reader.take(read_limit).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            ".rveacoustics exceeds the supported file size",
        ));
    }
    Ok(bytes)
}

/// Writes to a sibling temporary file and publishes it with a rename only if `is_current`
/// remains true through the write.
pub fn write_baked_acoustics_atomic(
    path: &Path,
    baked: &BakedAcoustics,
    mut is_current: impl FnMut() -> bool,
) -> io::Result<bool> {
    if !is_current() {
        return Ok(false);
    }
    let bytes = baked
        .encode()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing output filename"))?;
    let mut temporary = PathBuf::from(parent);
    let id = TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
    temporary.push(format!(
        "{}.{}.{}.tmp",
        name.to_string_lossy(),
        std::process::id(),
        id
    ));
    let mut guard = TempFileGuard(temporary.clone());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if !is_current() {
        return Ok(false);
    }
    fs::rename(&temporary, path)?;
    guard.0 = PathBuf::new();
    Ok(true)
}

struct TempFileGuard(PathBuf);

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.0);
        }
    }
}

#[derive(Default)]
struct CancellationState {
    status: Mutex<CancellationStatus>,
    wake: Condvar,
}

#[derive(Default)]
struct CancellationStatus {
    cancelled: bool,
    started: bool,
    finished: bool,
}

#[derive(Clone, Default)]
pub struct AcousticBakeCancellation {
    state: Arc<CancellationState>,
}

impl AcousticBakeCancellation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let mut state = self
            .state
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.cancelled = true;
        self.state.wake.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.state
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .cancelled
    }

    pub(crate) fn native_bake_started(&self) {
        let mut state = self
            .state
            .status
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.started = true;
        self.state.wake.notify_all();
    }

    pub(crate) fn run_native_bake(
        &self,
        cancel_bake: crate::steam::ffi::IplReflectionsBakerCancelBakeFn,
        context: *mut std::ffi::c_void,
        bake: impl FnOnce(),
    ) {
        self.run_native_bake_inner(cancel_bake, context, || {}, bake);
    }

    #[cfg(test)]
    fn run_native_bake_with_wait_hook(
        &self,
        cancel_bake: crate::steam::ffi::IplReflectionsBakerCancelBakeFn,
        context: *mut std::ffi::c_void,
        before_wait: impl FnMut() + Send + 'static,
        bake: impl FnOnce(),
    ) {
        self.run_native_bake_inner(cancel_bake, context, before_wait, bake);
    }

    fn run_native_bake_inner(
        &self,
        cancel_bake: crate::steam::ffi::IplReflectionsBakerCancelBakeFn,
        context: *mut std::ffi::c_void,
        mut before_wait: impl FnMut() + Send + 'static,
        bake: impl FnOnce(),
    ) {
        {
            let mut state = self
                .state
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if state.cancelled {
                return;
            }
            state.started = false;
            state.finished = false;
        }
        let state = Arc::clone(&self.state);
        let context = context as usize;
        std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                let mut status = state
                    .status
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                while !status.finished && !(status.cancelled && status.started) {
                    before_wait();
                    status = state
                        .wake
                        .wait(status)
                        .unwrap_or_else(|error| error.into_inner());
                }
                if !status.finished && status.cancelled && status.started {
                    drop(status);
                    // The bake thread owns the context until this scoped watcher is joined.
                    unsafe { cancel_bake(context as *mut std::ffi::c_void) };
                }
            });
            bake();
            self.state
                .status
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .finished = true;
            self.state.wake.notify_all();
            let _ = watcher.join();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_scene::{SceneDocument, World};

    fn material(_: &str) -> Result<AcousticMaterialAsset, String> {
        Ok(AcousticMaterialAsset::default())
    }

    fn world(source: &str) -> World {
        let document = SceneDocument::parse("scene.rvescene", source).unwrap();
        World::from_document(&document).unwrap()
    }

    fn prefab_world(unrelated_first: bool, persistent: bool) -> World {
        const ROOM: &str = "[[objects]]\nid = \"room\"\n[[objects]]\nid = \"wall\"\nparent = \"room\"\n[objects.acoustic_shape]\nhalf_extents = [2.0, 2.0, 0.1]\ngroup = \"hall\"\nrole = \"detail\"\n";
        const EMPTY: &str = "[[objects]]\nid = \"root\"\n";
        let mut source = String::from(
            "[[assets]]\npath = \"/prefabs/room.rveprefab\"\n[[assets]]\npath = \"/prefabs/empty.rveprefab\"\n",
        );
        if persistent {
            source.push_str("[[objects]]\nid = \"keep\"\nkeep_on_load = true\n");
        }
        source.push_str(
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"probes\"\n[objects.acoustic_probes]\nhalf_extents = [3.0, 1.0, 3.0]\nspacing = 1.0\nheight = 1.5\n",
        );
        let instances = if unrelated_first {
            "[[instances]]\nid = \"extra\"\nprefab = \"/prefabs/empty.rveprefab\"\n[[instances]]\nid = \"main\"\nprefab = \"/prefabs/room.rveprefab\"\n"
        } else {
            "[[instances]]\nid = \"main\"\nprefab = \"/prefabs/room.rveprefab\"\n[[instances]]\nid = \"extra\"\nprefab = \"/prefabs/empty.rveprefab\"\n"
        };
        source.push_str(instances);
        let document = SceneDocument::parse("scene.rvescene", &source).unwrap();
        let expanded = engine_scene::prefab::expand(&document, &mut |path| {
            let prefab = match path.as_str() {
                "prefabs/room.rveprefab" => ROOM,
                "prefabs/empty.rveprefab" => EMPTY,
                _ => panic!("unexpected prefab path: {path}"),
            };
            SceneDocument::parse_prefab(format!("/{path}"), prefab)
        })
        .unwrap();
        World::from_document(&expanded.document).unwrap()
    }

    fn scene(name: &str, extra: &str) -> String {
        format!(
            "[[objects]]\nid = \"camera\"\nname = \"camera\"\n[objects.camera]\n[[objects]]\nid = \"room\"\nname = \"{name}\"\n{extra}\n[objects.acoustic_shape]\nhalf_extents = [4.0, 2.0, 4.0]\ngroup = \"room\"\n[[objects]]\nid = \"probes\"\n[objects.acoustic_probes]\nhalf_extents = [3.0, 1.0, 3.0]\nspacing = 2.0\nheight = 1.5\n"
        )
    }

    fn moved(shape: &AcousticShapeInstance, x: f64) -> WorldPosition {
        shape.placement.position.translated([x, 0.0, 0.0]).unwrap()
    }

    fn at(position: [f64; 3]) -> WorldPosition {
        WorldPosition::from_meters(position).unwrap()
    }

    fn placed(x: f32) -> AcousticPlacement {
        AcousticPlacement::from_matrix(crate::acoustic_scene::tests::translation([x, 0.0, 0.0]))
            .unwrap()
    }

    #[test]
    fn input_hash_covers_acoustic_inputs_and_ignores_object_names_and_other_components() {
        let base = snapshot_acoustic_bake_inputs(
            &world(&scene("Room", "tag = \"one\"")),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap();
        let unrelated_edit = snapshot_acoustic_bake_inputs(
            &world(&scene("Renamed", "tag = \"two\"")),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap();
        assert_eq!(base.input_hash(), unrelated_edit.input_hash());

        let mut changed = base.clone();
        changed.shapes[0].geometry.shape.radius += 0.25;
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.shapes[0].geometry.placement.position = moved(&base.shapes[0].geometry, 1.0);
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.shapes[0].material.absorption[0] += 0.1;
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.probes[0].component.spacing += 0.1;
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.settings.acoustic_group_margin += 0.1;
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.shapes[0].geometry.shape.group.push_str("-changed");
        assert_ne!(base.input_hash(), changed.input_hash());
        changed = base.clone();
        changed.shapes[0].geometry.instance = Some("prefab-instance".to_owned());
        assert_ne!(base.input_hash(), changed.input_hash());
    }

    #[test]
    fn input_hash_ignores_instance_slot_changes_and_unrelated_object_order() {
        let mut replaced = prefab_world(false, true);
        let previous_instance = replaced.handle("main").unwrap();
        let before =
            snapshot_acoustic_bake_inputs(&replaced, AcousticBakeSettings::default(), material)
                .unwrap();
        let replacement = prefab_world(false, false);
        replaced.replace_nonpersistent(replacement).unwrap();
        let new_instance = replaced.handle("main").unwrap();
        assert_ne!(previous_instance, new_instance);
        let after =
            snapshot_acoustic_bake_inputs(&replaced, AcousticBakeSettings::default(), material)
                .unwrap();
        assert_eq!(before.input_hash(), after.input_hash());

        let ordered = snapshot_acoustic_bake_inputs(
            &prefab_world(false, false),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap();
        let reordered = snapshot_acoustic_bake_inputs(
            &prefab_world(true, false),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap();
        assert_eq!(ordered.shapes[0].geometry.instance.as_deref(), Some("main"));
        assert_eq!(ordered.input_hash(), reordered.input_hash());
    }

    #[test]
    fn bake_group_state_key_matches_the_runtime_key() {
        let inputs = snapshot_acoustic_bake_inputs(
            &prefab_world(false, false),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap();
        let probe = crate::steam::ffi::IPLSphere {
            center: crate::steam::ffi::IPLVector3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            radius: 0.1,
        };
        let bake_key = group_generated_probes_by_auto_state(&inputs, [0; 3], [probe])
            .unwrap()
            .remove(0)
            .0;
        let mut runtime =
            crate::acoustic_scene::AcousticModel::new(inputs.settings.acoustic_group_margin);
        runtime.set_shapes(
            inputs
                .shapes
                .iter()
                .map(|shape| shape.geometry.clone())
                .collect(),
            |_| AcousticMaterialAsset::default(),
        );
        runtime.set_listener(at([0.0; 3]));
        runtime.plan();
        assert_eq!(Some(bake_key), runtime.baked_state_key());
    }

    #[test]
    fn bounded_sidecar_reader_stops_after_max_plus_one_bytes() {
        let mut source = io::Cursor::new(vec![0; 16]);
        let error = read_limited(&mut source, 4).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert_eq!(source.position(), 5);
    }

    #[test]
    fn cancellation_before_native_start_skips_the_bake_and_native_cancel() {
        unsafe extern "C" fn record_cancel(context: *mut std::ffi::c_void) {
            // SAFETY: the test passes a live atomic for the duration of the synchronous call.
            let called = unsafe { &*context.cast::<std::sync::atomic::AtomicBool>() };
            called.store(true, Ordering::Release);
        }

        let cancellation = AcousticBakeCancellation::new();
        cancellation.cancel();
        let cancel_called = std::sync::atomic::AtomicBool::new(false);
        let mut bake_started = false;
        cancellation.run_native_bake(
            record_cancel,
            (&cancel_called as *const std::sync::atomic::AtomicBool)
                .cast_mut()
                .cast(),
            || bake_started = true,
        );
        assert!(!bake_started);
        assert!(!cancel_called.load(Ordering::Acquire));
    }

    #[test]
    fn cancellation_before_native_start_is_delivered_after_the_bake_starts() {
        #[derive(Debug, PartialEq)]
        enum Event {
            Waiting,
            Cancelled(bool),
        }

        struct FakeNativeBake {
            started: std::sync::atomic::AtomicBool,
            events: std::sync::mpsc::Sender<Event>,
            release: std::sync::mpsc::Sender<()>,
        }

        unsafe extern "C" fn fake_cancel(context: *mut std::ffi::c_void) {
            // SAFETY: the boxed fake backend stays alive until the scoped bake returns.
            let backend = unsafe { &*context.cast::<FakeNativeBake>() };
            let started = backend.started.load(Ordering::Acquire);
            let _ = backend.events.send(Event::Cancelled(started));
            let _ = backend.release.send(());
        }

        let cancellation = AcousticBakeCancellation::new();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (enter_tx, enter_rx) = std::sync::mpsc::channel();
        let (events_tx, events_rx) = std::sync::mpsc::channel();
        let wait_events_tx = events_tx.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let start_release_tx = release_tx.clone();
        let force_release_tx = release_tx.clone();
        let backend = Box::new(FakeNativeBake {
            started: std::sync::atomic::AtomicBool::new(false),
            events: events_tx,
            release: release_tx,
        });
        let context = (&*backend as *const FakeNativeBake)
            .cast_mut()
            .cast::<std::ffi::c_void>() as usize;
        let worker_cancellation = cancellation.clone();
        let worker = std::thread::spawn(move || {
            let bake_cancellation = worker_cancellation.clone();
            worker_cancellation.run_native_bake_with_wait_hook(
                fake_cancel,
                context as *mut std::ffi::c_void,
                move || wait_events_tx.send(Event::Waiting).unwrap(),
                move || {
                    enter_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                    backend.started.store(true, Ordering::Release);
                    bake_cancellation.native_bake_started();
                    started_tx.send(()).unwrap();
                    release_rx.recv().unwrap();
                },
            );
        });
        enter_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            events_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap(),
            Event::Waiting
        );
        cancellation.cancel();
        let before_start = events_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .ok();
        start_release_tx.send(()).unwrap();
        started_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap();
        let after_start = match before_start.as_ref() {
            Some(Event::Waiting) => events_rx
                .recv_timeout(std::time::Duration::from_secs(2))
                .ok(),
            _ => None,
        };
        let _ = force_release_tx.send(());
        worker.join().unwrap();
        assert_eq!(before_start, Some(Event::Waiting));
        assert_eq!(after_start, Some(Event::Cancelled(true)));
    }

    #[test]
    fn probe_volume_contains_uses_its_world_transform() {
        let probe = snapshot_acoustic_bake_inputs(
            &world(&scene("Room", "")),
            AcousticBakeSettings::default(),
            material,
        )
        .unwrap()
        .probes[0];
        assert!(probe.contains(at([0.0, 0.0, 0.0])));
        assert!(!probe.contains(at([4.0, 0.0, 0.0])));

        let mut shifted = probe;
        shifted.placement.position = at([5.0, 0.0, 0.0]);
        assert!(shifted.contains(at([5.0, 0.0, 0.0])));
        assert!(!shifted.contains(at([0.0, 0.0, 0.0])));
    }

    fn baked(hash: [u8; 32]) -> BakedAcoustics {
        BakedAcoustics::new(
            hash,
            vec![BakedProbeBatch {
                state_key: AcousticBakeStateKey::from_bytes([3; 32]),
                origin: [9_765, 0, -9_766],
                data: vec![1, 2, 3, 4],
            }],
        )
        .unwrap()
    }

    #[test]
    fn corrupt_truncated_foreign_and_stale_files_never_reach_the_native_loader() {
        let valid = baked([7; 32]).encode().unwrap();
        let mut corrupted = valid.clone();
        *corrupted.last_mut().unwrap() ^= 0xff;
        let mut wrong_version = valid.clone();
        wrong_version[8] ^= 1;
        for (bytes, hash) in [
            (&valid[..valid.len() - 1], [7; 32]),
            (corrupted.as_slice(), [7; 32]),
            (wrong_version.as_slice(), [7; 32]),
            (valid.as_slice(), [8; 32]),
        ] {
            let loads = std::cell::Cell::new(0);
            assert!(
                load_validated_probe_batches(bytes, hash, |_| {
                    loads.set(loads.get() + 1);
                    Ok(())
                })
                .is_err()
            );
            assert_eq!(loads.get(), 0);
        }
    }

    #[test]
    fn runtime_source_selection_requires_matching_state_and_volume_origin() {
        let key = AcousticBakeStateKey::from_bytes([3; 32]);
        let origin = [9_765, 0, -9_766];
        let batches = baked([7; 32]).batches;
        assert_eq!(
            select_baked_reverb_state(Some(key), Some(origin), &batches),
            Some((key, origin))
        );
        let other = AcousticBakeStateKey::from_bytes([9; 32]);
        for (key, volume, batches) in [
            (Some(other), Some(origin), &batches[..]),
            (Some(key), Some([0; 3]), &batches[..]),
            (Some(key), None, &batches[..]),
            (None, Some(origin), &batches[..]),
            (Some(key), Some(origin), &[][..]),
        ] {
            assert_eq!(select_baked_reverb_state(key, volume, batches), None);
        }
    }

    #[test]
    fn the_first_format_version_is_rejected_before_its_body_is_read() {
        let mut old = baked([7; 32]).encode().unwrap();
        old[8..12].copy_from_slice(&1_u32.to_le_bytes());
        old.truncate(52);
        assert_eq!(
            BakedAcoustics::decode(&old, [7; 32]).unwrap_err(),
            ".rveacoustics format version is not supported"
        );
    }

    #[test]
    fn the_streamed_check_agrees_with_the_decoder() {
        let valid = baked([7; 32]).encode().unwrap();
        let check = |bytes: &[u8], hash| {
            let result = verify_baked_acoustics(bytes, bytes.len() as u64, hash);
            assert_eq!(
                result.is_ok_and(|current| current),
                BakedAcoustics::decode(bytes, hash).is_ok()
            );
            BakedAcoustics::decode(bytes, hash).is_ok()
        };
        assert!(check(&valid, [7; 32]));
        assert!(!check(&valid, [8; 32]));
        for length in 0..valid.len() {
            assert!(!check(&valid[..length], [7; 32]), "{length}");
        }
        let mut longer = valid.clone();
        longer.push(0);
        assert!(!check(&longer, [7; 32]));
        for index in 0..valid.len() {
            let mut damaged = valid.clone();
            damaged[index] ^= 0x80;
            assert!(!check(&damaged, [7; 32]), "{index}");
        }
    }

    #[test]
    fn one_state_may_have_a_batch_for_every_origin_but_not_two_for_one() {
        let batch = baked([7; 32]).batches.remove(0);
        let other_origin = BakedProbeBatch {
            origin: [0; 3],
            ..batch.clone()
        };
        let file = BakedAcoustics::new([7; 32], vec![batch.clone(), other_origin.clone()]).unwrap();
        let decoded = BakedAcoustics::decode(&file.encode().unwrap(), [7; 32]).unwrap();
        assert_eq!(decoded, file);
        assert_eq!(decoded.batch(other_origin.id()), Some(&other_origin));
        assert!(BakedAcoustics::new([7; 32], vec![batch.clone(), batch]).is_err());
    }

    /// `[objects.transform]` of a group's root far from the origin and its child shape.
    fn far_scene(sector: i32, child: &str) -> World {
        world(&format!(
            "[[objects]]\nid = \"camera\"\n[objects.camera]\n\
             [[objects]]\nid = \"root\"\n[objects.transform]\nposition_parts = {{ sector = [{sector}, 0, {sector}], offset = [3.25, 0.0, 0.0] }}\n\
             [[objects]]\nid = \"wall\"\nparent = \"root\"\n[objects.transform]\nposition = [{child}, 0.0, 0.0]\n[objects.acoustic_shape]\nhalf_extents = [4.0, 2.0, 4.0]\n\
             [[objects]]\nid = \"probes\"\nparent = \"root\"\n[objects.acoustic_probes]\nhalf_extents = [3.0, 1.0, 3.0]\nspacing = 2.0\nheight = 1.5\n"
        ))
    }

    #[test]
    fn the_input_hash_sees_a_centimeter_in_the_hierarchy_ten_thousand_kilometers_away() {
        for sector in [0, 9_765, -9_766] {
            let hash = |child: &str| {
                snapshot_acoustic_bake_inputs(
                    &far_scene(sector, child),
                    AcousticBakeSettings::default(),
                    material,
                )
                .unwrap()
                .input_hash()
            };
            assert_eq!(hash("1.0"), hash("1.0"));
            assert_ne!(hash("1.0"), hash("1.01"), "sector {sector}");
        }
    }

    #[test]
    fn volumes_share_a_near_origin_and_the_choice_ignores_their_order() {
        let volume = |index: u64, position: [f64; 3]| AcousticBakeProbeVolume {
            object: ObjectHandle::from_abi(index + 1).unwrap(),
            component: AcousticProbesComponent {
                half_extents: [1.0; 3],
                spacing: 1.0,
                height: 1.5,
            },
            placement: AcousticPlacement {
                position: at(position),
                ..placed(0.0)
            },
        };
        let far = 9_765.0 * 1024.0;
        let mut volumes = vec![
            volume(0, [far + 500.0, 0.0, 0.0]),
            // The next sector, still within the reach of the first origin.
            volume(1, [far + 600.0, 0.0, 0.0]),
            volume(2, [far + 1_500.0, 0.0, 0.0]),
            volume(3, [-far, 0.0, 3.0]),
        ];
        let origins = probe_origins(&volumes);
        assert_eq!(
            origins,
            [[9_765, 0, 0], [9_765, 0, 0], [9_766, 0, 0], [-9_765, 0, 0]]
        );
        volumes.reverse();
        let mut reversed = probe_origins(&volumes);
        reversed.reverse();
        assert_eq!(reversed, origins);
    }

    #[test]
    fn atomic_publication_discards_a_generation_that_became_stale() {
        let dir = std::env::temp_dir().join(format!("rve-acoustic-bake-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scene.rveacoustics");
        let _ = fs::remove_file(&path);
        let mut checks = 0;
        assert!(
            !write_baked_acoustics_atomic(&path, &baked([7; 32]), || {
                checks += 1;
                checks == 1
            })
            .unwrap()
        );
        assert!(!path.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 0);
        assert!(write_baked_acoustics_atomic(&path, &baked([7; 32]), || true).unwrap());
        assert_eq!(
            BakedAcoustics::decode(&fs::read(&path).unwrap(), [7; 32]).unwrap(),
            baked([7; 32])
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn more_than_eight_probe_group_states_returns_a_useful_error() {
        let shapes = (0..9)
            .map(|index| AcousticBakeShape {
                geometry: AcousticShapeInstance {
                    object: ObjectHandle::from_abi(index + 1).unwrap(),
                    instance: None,
                    shape: engine_scene::AcousticShapeComponent {
                        group: format!("group-{index}"),
                        ..engine_scene::AcousticShapeComponent::default()
                    },
                    placement: placed(index as f32 * 100.0),
                },
                material: AcousticMaterialAsset::default(),
            })
            .collect();
        let inputs =
            AcousticBakeInputs::from_resolved(shapes, Vec::new(), AcousticBakeSettings::default());
        let probes = (0..9).map(|index| crate::steam::ffi::IPLSphere {
            center: crate::steam::ffi::IPLVector3 {
                x: index as f32 * 100.0,
                y: 0.0,
                z: 0.0,
            },
            radius: 0.1,
        });
        let error = match group_generated_probes_by_auto_state(&inputs, [0; 3], probes) {
            Ok(_) => panic!("expected the bake state limit to be exceeded"),
            Err(error) => error,
        };
        assert!(error.contains("more than 8 geometry states"));
        assert!(error.contains("split the probe volume"));
    }

    #[test]
    fn state_limit_applies_to_each_volume_and_identical_states_share_a_batch() {
        let shapes = (0..9)
            .map(|index| AcousticBakeShape {
                geometry: AcousticShapeInstance {
                    object: ObjectHandle::from_abi(index + 1).unwrap(),
                    instance: None,
                    shape: engine_scene::AcousticShapeComponent {
                        group: format!("group-{index}"),
                        ..engine_scene::AcousticShapeComponent::default()
                    },
                    placement: placed(index as f32 * 100.0),
                },
                material: AcousticMaterialAsset::default(),
            })
            .collect();
        let inputs =
            AcousticBakeInputs::from_resolved(shapes, Vec::new(), AcousticBakeSettings::default());
        let sphere = |index: usize| crate::steam::ffi::IPLSphere {
            center: crate::steam::ffi::IPLVector3 {
                x: index as f32 * 100.0,
                y: 0.0,
                z: 0.0,
            },
            radius: 0.1,
        };
        let grouped = group_generated_probe_volumes_by_auto_state(
            &inputs,
            [0; 3],
            [(0..5).map(sphere).collect(), (5..9).map(sphere).collect()],
        )
        .unwrap();
        assert_eq!(grouped.len(), 9);
        assert!(grouped.iter().all(|(_, probes)| probes.len() == 1));
    }

    #[test]
    fn scene_sidecar_uses_the_rveacoustics_extension() {
        assert_eq!(
            acoustic_bake_sidecar_path(Path::new("Levels/room.rvescene")),
            Some(PathBuf::from("Levels/room.rveacoustics"))
        );
        assert_eq!(
            acoustic_bake_sidecar_path(Path::new("room.rveprefab")),
            None
        );
    }
}
