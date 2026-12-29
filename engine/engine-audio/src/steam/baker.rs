//! Steam Audio probe generation, reflections baking, and probe-batch serialization.

use super::backend::SteamContext;
use super::ffi::*;
use super::loader::SteamApi;
use crate::acoustic::REVERB_DURATION_SECONDS;
use crate::acoustic_bake::{
    AcousticBakeCancellation, AcousticBakeInputs, BakedAcoustics, BakedProbeBatch,
    group_generated_probe_volumes_by_auto_state, probe_origins,
};
use crate::acoustic_scene::{
    AcousticGroupKey, AcousticOrigin, bake_group_bounds, bake_meshes, origin_position,
};
use engine_scene::AcousticShapeRole;
use std::collections::HashMap;
use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex};

const MAX_PROBES_PER_BAKE: usize = 262_144;
const BAKE_RAYS: i32 = 4096;
const BAKE_DIFFUSE_SAMPLES: i32 = 32;
const BAKE_BOUNCES: i32 = 16;
const BAKE_THREADS: i32 = 2;
/// Steam Audio's native baker has process-wide in-progress and cancel state.
static NATIVE_BAKE_GATE: Mutex<()> = Mutex::new(());

fn with_native_bake_lifetime<T>(bake: impl FnOnce() -> T) -> T {
    let _gate = NATIVE_BAKE_GATE
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    bake()
}

pub(crate) fn bake(
    library_path: &Path,
    inputs: &AcousticBakeInputs,
    cancellation: &AcousticBakeCancellation,
    progress: impl FnMut(f32),
) -> Result<BakedAcoustics, String> {
    with_native_bake_lifetime(|| bake_locked(library_path, inputs, cancellation, progress))
}

fn bake_locked(
    library_path: &Path,
    inputs: &AcousticBakeInputs,
    cancellation: &AcousticBakeCancellation,
    mut progress: impl FnMut(f32),
) -> Result<BakedAcoustics, String> {
    let api = Arc::new(SteamApi::load(library_path)?);
    let context = SteamContext::new(Arc::clone(&api))?;
    if inputs.probes.is_empty() {
        return Err("acoustic bake has no probe volumes".to_owned());
    }
    let volume_origins = probe_origins(&inputs.probes);
    let mut origins = volume_origins.clone();
    origins.sort_unstable();
    origins.dedup();
    let bounds = origins
        .iter()
        .map(|origin| (*origin, bake_group_bounds(&inputs.shapes, *origin)))
        .collect::<HashMap<_, _>>();

    // Every origin has its own batches with coordinates relative to it.
    let mut states = Vec::new();
    let mut probe_count = 0;
    for &origin in &origins {
        let all_detail = bounds[&origin]
            .keys()
            .map(|key| (key.clone(), AcousticShapeRole::Detail))
            .collect::<HashMap<_, _>>();
        let geometry = bake_meshes(inputs, &all_detail, origin);
        let probe_scene = SceneOwner::new(Arc::clone(&context), &geometry)?;
        let mut probe_volumes = Vec::new();
        for (volume, _) in inputs
            .probes
            .iter()
            .zip(&volume_origins)
            .filter(|(_, volume_origin)| **volume_origin == origin)
        {
            if cancellation.is_cancelled() {
                return Err("acoustic bake was cancelled".to_owned());
            }
            let array = ProbeArrayOwner::new(Arc::clone(&context))?;
            let mut params = IPLProbeGenerationParams {
                generation_type: IPLProbeGenerationType::IPL_PROBEGENERATIONTYPE_UNIFORMFLOOR,
                spacing: volume.component.spacing,
                height: volume.component.height,
                transform: generation_transform(volume, origin),
            };
            unsafe {
                (api.probe_array_generate_probes)(array.handle, probe_scene.scene, &mut params);
            }
            let count = unsafe { (api.probe_array_get_num_probes)(array.handle) };
            if count < 0 {
                return Err("Steam Audio returned an invalid generated probe count".to_owned());
            }
            probe_count += count as usize;
            if probe_count > MAX_PROBES_PER_BAKE {
                return Err(format!(
                    "acoustic bake exceeds {MAX_PROBES_PER_BAKE} probes; increase spacing or reduce probe volume size"
                ));
            }
            probe_volumes.push(
                (0..count)
                    .map(|index| unsafe { (api.probe_array_get_probe)(array.handle, index) })
                    .collect(),
            );
        }
        for (state_key, probes) in
            group_generated_probe_volumes_by_auto_state(inputs, origin, probe_volumes)?
        {
            states.push((origin, state_key, probes));
        }
    }

    let batch_count = states.len();
    let mut batches = Vec::with_capacity(batch_count);
    for (index, (origin, state_key, state_probes)) in states.into_iter().enumerate() {
        if cancellation.is_cancelled() {
            return Err("acoustic bake was cancelled".to_owned());
        }
        let first = state_probes[0].center;
        let roles = roles_at_position(
            &bounds[&origin],
            [first.x, first.y, first.z],
            inputs.settings.acoustic_group_margin,
        );
        let meshes = bake_meshes(inputs, &roles, origin);
        let scene = SceneOwner::new(Arc::clone(&context), &meshes)?;
        let batch = ProbeBatchOwner::new(Arc::clone(&context))?;
        for probe in state_probes {
            unsafe { (api.probe_batch_add_probe)(batch.handle, probe) };
        }
        unsafe { (api.probe_batch_commit)(batch.handle) };

        let mut params = bake_params(scene.scene, batch.handle);
        let mut progress_state = ProgressState {
            callback: &mut progress,
            cancellation: cancellation.clone(),
            portion_start: index as f32 / batch_count as f32,
            portion_size: 1.0 / batch_count as f32,
            panicked: false,
        };
        let user_data = (&mut progress_state as *mut ProgressState<'_>).cast::<c_void>();
        cancellation.run_native_bake(
            api.reflections_baker_cancel_bake,
            context.handle,
            || unsafe {
                (api.reflections_baker_bake)(
                    context.handle,
                    &mut params,
                    Some(report_progress),
                    user_data,
                );
            },
        );
        if cancellation.is_cancelled() {
            return Err("acoustic bake was cancelled".to_owned());
        }
        if progress_state.panicked {
            return Err("acoustic bake progress callback panicked".to_owned());
        }
        let mut identifier = baked_identifier();
        if unsafe { (api.probe_batch_get_data_size)(batch.handle, &mut identifier) } == 0 {
            return Err("Steam Audio produced no baked reverb data".to_owned());
        }

        let serialized = SerializedObjectOwner::empty(Arc::clone(&context))?;
        unsafe { (api.probe_batch_save)(batch.handle, serialized.handle) };
        let size = unsafe { (api.serialized_object_get_size)(serialized.handle) };
        if size == 0 {
            return Err("Steam Audio serialized an empty probe batch".to_owned());
        }
        let data = unsafe { (api.serialized_object_get_data)(serialized.handle) };
        if data.is_null() {
            return Err("Steam Audio returned a null serialized probe batch".to_owned());
        }
        let bytes = unsafe { std::slice::from_raw_parts(data, size) }.to_vec();
        batches.push(BakedProbeBatch {
            state_key,
            origin,
            data: bytes,
        });
    }
    progress(1.0);
    BakedAcoustics::new(inputs.input_hash(), batches)
}

fn roles_at_position(
    bounds: &HashMap<AcousticGroupKey, ([f32; 3], [f32; 3])>,
    position: [f32; 3],
    margin: f32,
) -> HashMap<AcousticGroupKey, AcousticShapeRole> {
    bounds
        .iter()
        .map(|(key, (min, max))| {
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
        })
        .collect()
}

fn generation_transform(
    volume: &crate::acoustic_bake::AcousticBakeProbeVolume,
    origin: AcousticOrigin,
) -> IPLMatrix4x4 {
    let transform = volume.placement.matrix(origin_position(origin));
    let half = volume.component.half_extents;
    let local = [
        2.0 * half[0],
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 * half[1],
        0.0,
        0.0,
        0.0,
        0.0,
        2.0 * half[2],
        0.0,
        -half[0],
        -half[1],
        -half[2],
        1.0,
    ];
    let mut composed = [0.0; 16];
    for column in 0..4 {
        for row in 0..4 {
            composed[column * 4 + row] = (0..4)
                .map(|inner| transform[inner * 4 + row] * local[column * 4 + inner])
                .sum();
        }
    }
    IPLMatrix4x4 {
        elements: std::array::from_fn(|row| {
            std::array::from_fn(|column| composed[column * 4 + row])
        }),
    }
}

fn bake_params(scene: IPLScene, batch: IPLProbeBatch) -> IPLReflectionsBakeParams {
    IPLReflectionsBakeParams {
        scene,
        probe_batch: batch,
        scene_type: IPLSceneType::IPL_SCENETYPE_DEFAULT,
        identifier: baked_identifier(),
        bake_flags: IPL_REFLECTIONSBAKEFLAGS_BAKECONVOLUTION,
        num_rays: BAKE_RAYS,
        num_diffuse_samples: BAKE_DIFFUSE_SAMPLES,
        num_bounces: BAKE_BOUNCES,
        simulated_duration: REVERB_DURATION_SECONDS,
        saved_duration: REVERB_DURATION_SECONDS,
        order: 1,
        num_threads: BAKE_THREADS,
        ray_batch_size: 1,
        irradiance_min_distance: 1.0,
        bake_batch_size: 1,
        opencl_device: ptr::null_mut(),
        radeon_rays_device: ptr::null_mut(),
    }
}

fn baked_identifier() -> IPLBakedDataIdentifier {
    IPLBakedDataIdentifier {
        data_type: IPLBakedDataType::IPL_BAKEDDATATYPE_REFLECTIONS,
        variation: IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_REVERB,
        endpoint_influence: IPLSphere {
            center: IPLVector3::default(),
            radius: 0.0,
        },
    }
}

fn check_status(function: &str, result: i32) -> Result<(), String> {
    if result == IPL_STATUS_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "Steam Audio {function} failed with status {result}"
        ))
    }
}

struct SceneOwner {
    context: Arc<SteamContext>,
    scene: IPLScene,
    meshes: Vec<IPLStaticMesh>,
}

impl SceneOwner {
    fn new(
        context: Arc<SteamContext>,
        meshes: &[crate::acoustic_scene::MeshData],
    ) -> Result<Self, String> {
        let api = Arc::clone(&context.api);
        let mut owner = Self {
            scene: ptr::null_mut(),
            context,
            meshes: Vec::new(),
        };
        let mut settings = IPLSceneSettings {
            scene_type: IPLSceneType::IPL_SCENETYPE_DEFAULT,
            closest_hit_callback: None,
            any_hit_callback: None,
            batched_closest_hit_callback: None,
            batched_any_hit_callback: None,
            user_data: ptr::null_mut(),
            embree_device: ptr::null_mut(),
            radeon_rays_device: ptr::null_mut(),
        };
        check_status("iplSceneCreate", unsafe {
            (api.scene_create)(owner.context.handle, &mut settings, &mut owner.scene)
        })?;
        for mesh in meshes {
            owner.add_mesh(mesh)?;
        }
        unsafe { (api.scene_commit)(owner.scene) };
        Ok(owner)
    }

    fn add_mesh(&mut self, mesh: &crate::acoustic_scene::MeshData) -> Result<(), String> {
        if mesh.triangles.is_empty() {
            return Ok(());
        }
        let api = &self.context.api;
        let mut vertices = mesh
            .vertices
            .iter()
            .map(|value| IPLVector3 {
                x: value[0],
                y: value[1],
                z: value[2],
            })
            .collect::<Vec<_>>();
        let mut triangles = mesh
            .triangles
            .iter()
            .map(|indices| IPLTriangle { indices: *indices })
            .collect::<Vec<_>>();
        let mut material_indices = mesh.material_indices.clone();
        let mut materials = mesh
            .materials
            .iter()
            .map(|material| IPLMaterial {
                absorption: material.absorption,
                scattering: material.scattering,
                transmission: material.transmission,
            })
            .collect::<Vec<_>>();
        let mut settings = IPLStaticMeshSettings {
            num_vertices: vertices.len() as i32,
            num_triangles: triangles.len() as i32,
            num_materials: materials.len() as i32,
            vertices: vertices.as_mut_ptr(),
            triangles: triangles.as_mut_ptr(),
            material_indices: material_indices.as_mut_ptr(),
            materials: materials.as_mut_ptr(),
        };
        let mut handle = ptr::null_mut();
        check_status("iplStaticMeshCreate", unsafe {
            (api.static_mesh_create)(self.scene, &mut settings, &mut handle)
        })?;
        unsafe { (api.static_mesh_add)(handle, self.scene) };
        self.meshes.push(handle);
        Ok(())
    }
}

impl Drop for SceneOwner {
    fn drop(&mut self) {
        let api = &self.context.api;
        for mut mesh in self.meshes.drain(..) {
            unsafe {
                (api.static_mesh_remove)(mesh, self.scene);
                (api.static_mesh_release)(&mut mesh);
            }
        }
        if !self.scene.is_null() {
            unsafe { (api.scene_release)(&mut self.scene) };
        }
    }
}

struct ProbeArrayOwner {
    context: Arc<SteamContext>,
    handle: IPLProbeArray,
}

impl ProbeArrayOwner {
    fn new(context: Arc<SteamContext>) -> Result<Self, String> {
        let mut owner = Self {
            handle: ptr::null_mut(),
            context,
        };
        check_status("iplProbeArrayCreate", unsafe {
            (owner.context.api.probe_array_create)(owner.context.handle, &mut owner.handle)
        })?;
        Ok(owner)
    }
}

impl Drop for ProbeArrayOwner {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.context.api.probe_array_release)(&mut self.handle) };
        }
    }
}

struct ProbeBatchOwner {
    context: Arc<SteamContext>,
    handle: IPLProbeBatch,
}

impl ProbeBatchOwner {
    fn new(context: Arc<SteamContext>) -> Result<Self, String> {
        let mut owner = Self {
            handle: ptr::null_mut(),
            context,
        };
        check_status("iplProbeBatchCreate", unsafe {
            (owner.context.api.probe_batch_create)(owner.context.handle, &mut owner.handle)
        })?;
        Ok(owner)
    }
}

impl Drop for ProbeBatchOwner {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.context.api.probe_batch_release)(&mut self.handle) };
        }
    }
}

struct SerializedObjectOwner {
    context: Arc<SteamContext>,
    handle: IPLSerializedObject,
}

impl SerializedObjectOwner {
    fn empty(context: Arc<SteamContext>) -> Result<Self, String> {
        let mut owner = Self {
            handle: ptr::null_mut(),
            context,
        };
        let mut settings = IPLSerializedObjectSettings {
            data: ptr::null_mut(),
            size: 0,
        };
        check_status("iplSerializedObjectCreate", unsafe {
            (owner.context.api.serialized_object_create)(
                owner.context.handle,
                &mut settings,
                &mut owner.handle,
            )
        })?;
        Ok(owner)
    }
}

impl Drop for SerializedObjectOwner {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { (self.context.api.serialized_object_release)(&mut self.handle) };
        }
    }
}

struct ProgressState<'a> {
    callback: &'a mut dyn FnMut(f32),
    cancellation: AcousticBakeCancellation,
    portion_start: f32,
    portion_size: f32,
    panicked: bool,
}

unsafe extern "C" fn report_progress(progress: f32, user_data: *mut c_void) {
    if user_data.is_null() {
        return;
    }
    // SAFETY: the pointer refers to `progress_state` for the full synchronous bake call.
    let state = unsafe { &mut *user_data.cast::<ProgressState<'_>>() };
    state.cancellation.native_bake_started();
    let result = catch_unwind(AssertUnwindSafe(|| {
        (state.callback)(state.portion_start + progress.clamp(0.0, 1.0) * state.portion_size);
    }));
    if result.is_err() {
        state.panicked = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn native_bake_gate_excludes_a_second_worker_for_the_full_lifetime() {
        let (first_entered_tx, first_entered_rx) = mpsc::channel();
        let (release_first_tx, release_first_rx) = mpsc::channel();
        let first = std::thread::spawn(move || {
            with_native_bake_lifetime(|| {
                first_entered_tx.send(()).unwrap();
                release_first_rx.recv().unwrap();
            });
        });
        first_entered_rx.recv().unwrap();

        let gate_is_held = match NATIVE_BAKE_GATE.try_lock() {
            Ok(gate) => {
                drop(gate);
                false
            }
            Err(_) => true,
        };

        let (second_attempt_tx, second_attempt_rx) = mpsc::channel();
        let (second_entered_tx, second_entered_rx) = mpsc::channel();
        let second = std::thread::spawn(move || {
            second_attempt_tx.send(()).unwrap();
            with_native_bake_lifetime(|| second_entered_tx.send(()).unwrap());
        });
        second_attempt_rx.recv().unwrap();
        let second_entered_before_release = second_entered_rx.try_recv().is_ok();

        release_first_tx.send(()).unwrap();
        if !second_entered_before_release {
            second_entered_rx.recv().unwrap();
        }
        first.join().unwrap();
        second.join().unwrap();
        assert!(gate_is_held, "native lifetime must hold the process gate");
        assert!(!second_entered_before_release);
    }
}
