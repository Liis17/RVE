//! Steam Audio scene and simulator owned by `rve-acoustics`.

use super::backend::SteamContext;
use super::ffi::*;
use crate::acoustic::{
    ACOUSTIC_BLOCK_FRAMES, DirectParams, REVERB_AMBISONICS_ORDER, REVERB_DURATION_SECONDS,
};
use crate::acoustic_scene::MeshData;
use crate::acoustics::{AcousticSimulator, MAX_DIRECT_SOURCES};
use crate::mixer::Listener;
use std::collections::HashMap;
use std::ptr;
use std::sync::Arc;

/// Rays per volumetric occlusion test: Steam Audio's Unity default, smooth enough for moving
/// sources while staying cheap at the direct rate.
const OCCLUSION_SAMPLES: i32 = 16;
/// Radius of the volumetric source sphere, in meters (Steam Audio's Unity default).
const OCCLUSION_RADIUS: f32 = 1.0;
/// Rays traced through occluders for frequency-dependent transmission (Unity default).
const TRANSMISSION_RAYS: i32 = 3;
/// Real-time reverb rays and bounces: Steam Audio's documented real-time defaults for
/// listener-centric reverb.
const REVERB_RAYS: i32 = 4096;
const REVERB_BOUNCES: i32 = 16;
const REVERB_DIFFUSE_SAMPLES: i32 = 32;
/// Reflection simulation threads; one more than the default keeps the 250 ms period on
/// slower machines without taking cores from the game.
const SIMULATION_THREADS: i32 = 2;

pub(crate) struct SteamSimulator {
    context: Arc<SteamContext>,
    generation: u64,
    scene: IPLScene,
    simulator: IPLSimulator,
    reverb_source: IPLSource,
    probe_batch: IPLProbeBatch,
    meshes: HashMap<u64, IPLStaticMesh>,
    next_mesh: u64,
    sources: Vec<(usize, IPLSource)>,
}

// Native handles are used only from `rve-acoustics` after the move.
unsafe impl Send for SteamSimulator {}

fn vector(value: [f32; 3]) -> IPLVector3 {
    IPLVector3 {
        x: value[0],
        y: value[1],
        z: value[2],
    }
}

fn listener_space(listener: Listener) -> IPLCoordinateSpace3 {
    let (origin, right, ahead) = listener;
    let up = [
        right[1] * ahead[2] - right[2] * ahead[1],
        right[2] * ahead[0] - right[0] * ahead[2],
        right[0] * ahead[1] - right[1] * ahead[0],
    ];
    IPLCoordinateSpace3 {
        right: vector(right),
        up: vector(up),
        ahead: vector(ahead),
        origin: vector(origin),
    }
}

fn status(function: &str, status: i32) -> Result<(), String> {
    if status == IPL_STATUS_SUCCESS {
        Ok(())
    } else {
        Err(format!(
            "Steam Audio {function} failed with status {status}"
        ))
    }
}

impl SteamSimulator {
    pub(crate) fn new(
        context: Arc<SteamContext>,
        sample_rate: u32,
        generation: u64,
    ) -> Result<Self, String> {
        let mut simulator = Self {
            context,
            generation,
            scene: ptr::null_mut(),
            simulator: ptr::null_mut(),
            reverb_source: ptr::null_mut(),
            probe_batch: ptr::null_mut(),
            meshes: HashMap::new(),
            next_mesh: 0,
            sources: Vec::new(),
        };
        simulator.create(sample_rate)?;
        Ok(simulator)
    }

    fn create(&mut self, sample_rate: u32) -> Result<(), String> {
        let api = Arc::clone(&self.context.api);
        let mut scene_settings = IPLSceneSettings {
            scene_type: IPLSceneType::IPL_SCENETYPE_DEFAULT,
            closest_hit_callback: None,
            any_hit_callback: None,
            batched_closest_hit_callback: None,
            batched_any_hit_callback: None,
            user_data: ptr::null_mut(),
            embree_device: ptr::null_mut(),
            radeon_rays_device: ptr::null_mut(),
        };
        status("iplSceneCreate", unsafe {
            (api.scene_create)(self.context.handle, &mut scene_settings, &mut self.scene)
        })?;
        let mut settings = IPLSimulationSettings {
            flags: IPL_SIMULATIONFLAGS_DIRECT | IPL_SIMULATIONFLAGS_REFLECTIONS,
            scene_type: IPLSceneType::IPL_SCENETYPE_DEFAULT,
            reflection_type: IPL_REFLECTIONEFFECTTYPE_CONVOLUTION,
            max_num_occlusion_samples: OCCLUSION_SAMPLES,
            max_num_rays: REVERB_RAYS,
            num_diffuse_samples: REVERB_DIFFUSE_SAMPLES,
            max_duration: REVERB_DURATION_SECONDS,
            max_order: REVERB_AMBISONICS_ORDER,
            // Only the listener-centric reverb source simulates reflections.
            max_num_sources: 1,
            num_threads: SIMULATION_THREADS,
            ray_batch_size: 1,
            num_vis_samples: 1,
            sampling_rate: sample_rate as i32,
            frame_size: ACOUSTIC_BLOCK_FRAMES as i32,
            opencl_device: ptr::null_mut(),
            radeon_rays_device: ptr::null_mut(),
            tan_device: ptr::null_mut(),
        };
        status("iplSimulatorCreate", unsafe {
            (api.simulator_create)(self.context.handle, &mut settings, &mut self.simulator)
        })?;
        unsafe { (api.simulator_set_scene)(self.simulator, self.scene) };
        self.reverb_source = self.create_source(IPL_SIMULATIONFLAGS_REFLECTIONS)?;
        self.commit();
        Ok(())
    }

    fn create_source(&mut self, flags: i32) -> Result<IPLSource, String> {
        let api = &self.context.api;
        let mut settings = IPLSourceSettings { flags };
        let mut source = ptr::null_mut();
        status("iplSourceCreate", unsafe {
            (api.source_create)(self.simulator, &mut settings, &mut source)
        })?;
        unsafe { (api.source_add)(source, self.simulator) };
        Ok(source)
    }

    fn release_source(&mut self, mut source: IPLSource) {
        let api = &self.context.api;
        unsafe {
            (api.source_remove)(source, self.simulator);
            (api.source_release)(&mut source);
        }
    }
}

impl AcousticSimulator for SteamSimulator {
    fn device_generation(&self) -> u64 {
        self.generation
    }

    fn add_mesh(&mut self, mesh: &MeshData) -> Result<u64, String> {
        let api = &self.context.api;
        let mut vertices = mesh
            .vertices
            .iter()
            .map(|vertex| vector(*vertex))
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
        status("iplStaticMeshCreate", unsafe {
            (api.static_mesh_create)(self.scene, &mut settings, &mut handle)
        })?;
        unsafe { (api.static_mesh_add)(handle, self.scene) };
        self.next_mesh += 1;
        self.meshes.insert(self.next_mesh, handle);
        Ok(self.next_mesh)
    }

    fn remove_mesh(&mut self, mesh: u64) {
        let Some(mut handle) = self.meshes.remove(&mesh) else {
            return;
        };
        let api = &self.context.api;
        unsafe {
            (api.static_mesh_remove)(handle, self.scene);
            (api.static_mesh_release)(&mut handle);
        }
    }

    fn set_sources(&mut self, lanes: &[usize]) -> Result<(), String> {
        let current = std::mem::take(&mut self.sources);
        for (lane, source) in current {
            if lanes.contains(&lane) {
                self.sources.push((lane, source));
            } else {
                self.release_source(source);
            }
        }
        for &lane in lanes.iter().take(MAX_DIRECT_SOURCES) {
            if !self.sources.iter().any(|(known, _)| *known == lane) {
                let source = self.create_source(IPL_SIMULATIONFLAGS_DIRECT)?;
                self.sources.push((lane, source));
            }
        }
        Ok(())
    }

    fn set_baked_probe_batch(&mut self, serialized_batch: Option<&[u8]>) -> Result<(), String> {
        let api = Arc::clone(&self.context.api);
        if !self.probe_batch.is_null() {
            unsafe {
                (api.simulator_remove_probe_batch)(self.simulator, self.probe_batch);
                (api.probe_batch_release)(&mut self.probe_batch);
            }
        }
        let Some(data) = serialized_batch else {
            return Ok(());
        };
        let mut data = data.to_vec();
        let mut serialized = ptr::null_mut();
        let mut settings = IPLSerializedObjectSettings {
            data: data.as_mut_ptr(),
            size: data.len(),
        };
        let create_status = unsafe {
            (api.serialized_object_create)(self.context.handle, &mut settings, &mut serialized)
        };
        if let Err(error) = status("iplSerializedObjectCreate", create_status) {
            if !serialized.is_null() {
                unsafe { (api.serialized_object_release)(&mut serialized) };
            }
            return Err(error);
        }

        let mut probe_batch = ptr::null_mut();
        // The sidecar envelope and checksum are checked before this call, but they are not an
        // authenticity or FlatBuffer memory-safety boundary. Treat project and release content
        // as trusted: a forged body with a recomputed BLAKE3 digest can reach this native loader.
        let load_status =
            unsafe { (api.probe_batch_load)(self.context.handle, serialized, &mut probe_batch) };
        unsafe { (api.serialized_object_release)(&mut serialized) };
        if let Err(error) = status("iplProbeBatchLoad", load_status) {
            if !probe_batch.is_null() {
                unsafe { (api.probe_batch_release)(&mut probe_batch) };
            }
            return Err(error);
        }
        if probe_batch.is_null() {
            return Err("Steam Audio iplProbeBatchLoad returned a null probe batch".to_owned());
        }
        unsafe {
            (api.probe_batch_commit)(probe_batch);
            (api.simulator_add_probe_batch)(self.simulator, probe_batch);
        }
        self.probe_batch = probe_batch;
        Ok(())
    }

    fn commit(&mut self) {
        let api = &self.context.api;
        unsafe {
            (api.scene_commit)(self.scene);
            (api.simulator_commit)(self.simulator);
        }
    }

    fn run_direct(
        &mut self,
        listener: Listener,
        sources: &[(usize, [f32; 3])],
        results: &mut Vec<(usize, DirectParams)>,
    ) {
        let api = Arc::clone(&self.context.api);
        // SAFETY: every field is an integer, float, nullable pointer, optional callback or a
        // `repr(i32)` enum whose zero value is a valid variant.
        let mut shared: IPLSimulationSharedInputs = unsafe { std::mem::zeroed() };
        shared.listener = listener_space(listener);
        unsafe {
            (api.simulator_set_shared_inputs)(
                self.simulator,
                IPL_SIMULATIONFLAGS_DIRECT,
                &mut shared,
            )
        };
        for &(lane, position) in sources {
            let Some(&(_, source)) = self.sources.iter().find(|(known, _)| *known == lane) else {
                continue;
            };
            let mut inputs: IPLSimulationInputs = unsafe { std::mem::zeroed() };
            inputs.flags = IPL_SIMULATIONFLAGS_DIRECT;
            inputs.direct_flags = IPL_DIRECTSIMULATIONFLAGS_AIRABSORPTION
                | IPL_DIRECTSIMULATIONFLAGS_OCCLUSION
                | IPL_DIRECTSIMULATIONFLAGS_TRANSMISSION;
            inputs.source = IPLCoordinateSpace3 {
                origin: vector(position),
                ..listener_space(listener)
            };
            inputs.occlusion_type = IPLOcclusionType::IPL_OCCLUSIONTYPE_VOLUMETRIC;
            inputs.occlusion_radius = OCCLUSION_RADIUS;
            inputs.num_occlusion_samples = OCCLUSION_SAMPLES;
            inputs.num_transmission_rays = TRANSMISSION_RAYS;
            unsafe { (api.source_set_inputs)(source, IPL_SIMULATIONFLAGS_DIRECT, &mut inputs) };
        }
        unsafe { (api.simulator_run_direct)(self.simulator) };
        for &(lane, _) in sources {
            let Some(&(_, source)) = self.sources.iter().find(|(known, _)| *known == lane) else {
                continue;
            };
            let mut outputs: IPLSimulationOutputs = unsafe { std::mem::zeroed() };
            unsafe { (api.source_get_outputs)(source, IPL_SIMULATIONFLAGS_DIRECT, &mut outputs) };
            results.push((
                lane,
                DirectParams {
                    occlusion: outputs.direct.occlusion,
                    transmission: outputs.direct.transmission,
                    air_absorption: outputs.direct.air_absorption,
                },
            ));
        }
    }

    fn run_reflections(&mut self, listener: Listener) -> Option<(usize, i32, i32)> {
        let api = Arc::clone(&self.context.api);
        let mut shared: IPLSimulationSharedInputs = unsafe { std::mem::zeroed() };
        shared.listener = listener_space(listener);
        shared.num_rays = REVERB_RAYS;
        shared.num_bounces = REVERB_BOUNCES;
        shared.duration = REVERB_DURATION_SECONDS;
        shared.order = REVERB_AMBISONICS_ORDER;
        shared.irradiance_min_distance = 1.0;
        let mut inputs: IPLSimulationInputs = unsafe { std::mem::zeroed() };
        inputs.flags = IPL_SIMULATIONFLAGS_REFLECTIONS;
        // Listener-centric reverb: the source sits at the listener.
        inputs.source = listener_space(listener);
        inputs.reverb_scale = [1.0; IPL_NUM_BANDS];
        if !self.probe_batch.is_null() {
            inputs.baked = IPL_TRUE;
            inputs.baked_data_identifier = IPLBakedDataIdentifier {
                data_type: IPLBakedDataType::IPL_BAKEDDATATYPE_REFLECTIONS,
                variation: IPLBakedDataVariation::IPL_BAKEDDATAVARIATION_REVERB,
                endpoint_influence: IPLSphere {
                    center: IPLVector3::default(),
                    radius: 0.0,
                },
            };
        }
        unsafe {
            (api.simulator_set_shared_inputs)(
                self.simulator,
                IPL_SIMULATIONFLAGS_REFLECTIONS,
                &mut shared,
            );
            (api.source_set_inputs)(
                self.reverb_source,
                IPL_SIMULATIONFLAGS_REFLECTIONS,
                &mut inputs,
            );
            (api.simulator_run_reflections)(self.simulator);
        }
        let mut outputs: IPLSimulationOutputs = unsafe { std::mem::zeroed() };
        unsafe {
            (api.source_get_outputs)(
                self.reverb_source,
                IPL_SIMULATIONFLAGS_REFLECTIONS,
                &mut outputs,
            )
        };
        let reflections = outputs.reflections;
        (!reflections.ir.is_null()).then_some((
            reflections.ir as usize,
            reflections.num_channels,
            reflections.ir_size,
        ))
    }
}

impl Drop for SteamSimulator {
    fn drop(&mut self) {
        let api = Arc::clone(&self.context.api);
        for (_, source) in std::mem::take(&mut self.sources) {
            self.release_source(source);
        }
        if !self.reverb_source.is_null() {
            let source = std::mem::replace(&mut self.reverb_source, ptr::null_mut());
            self.release_source(source);
        }
        if !self.probe_batch.is_null() {
            unsafe {
                (api.simulator_remove_probe_batch)(self.simulator, self.probe_batch);
                (api.probe_batch_release)(&mut self.probe_batch);
            }
        }
        for mesh in self.meshes.keys().copied().collect::<Vec<_>>() {
            self.remove_mesh(mesh);
        }
        unsafe {
            if !self.simulator.is_null() {
                (api.simulator_release)(&mut self.simulator);
            }
            if !self.scene.is_null() {
                (api.scene_release)(&mut self.scene);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acoustic::{ACOUSTIC_BLOCK_FRAMES, AcousticBackend, ReverbIr, Spatializer};
    use crate::acoustic_bake::{
        AcousticBakeCancellation, AcousticBakeInputs, AcousticBakeProbeVolume,
        AcousticBakeSettings, AcousticBakeShape, bake_acoustics_to_file,
    };
    use crate::acoustic_scene::{
        AcousticGroupKey, AcousticPlacement, AcousticShapeInstance, bake_meshes, triangulate,
    };
    use crate::steam::backend::SteamBackend;
    use crate::steam::loader::SteamApi;
    use engine_scene::{
        AcousticProbesComponent, AcousticShapeComponent, AcousticShapeRole, ObjectHandle,
    };

    const RATE: u32 = 48_000;
    const LISTENER: Listener = ([0.0; 3], [1.0, 0.0, 0.0], [0.0, 0.0, -1.0]);

    fn context() -> Arc<SteamContext> {
        let path = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
        let api = Arc::new(SteamApi::load(std::path::Path::new(&path)).unwrap());
        SteamContext::new(api).unwrap()
    }

    /// The baked room stands 10,000 km from the world origin.
    const FAR_SECTOR: [i32; 3] = [9_765, 0, -9_766];

    fn far_placement(offset: [f32; 3]) -> AcousticPlacement {
        AcousticPlacement {
            position: engine_scene::WorldPosition::from_parts(FAR_SECTOR, offset).unwrap(),
            basis: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
        }
    }

    fn slab(center: [f32; 3], half_extents: [f32; 3]) -> MeshData {
        let shape = AcousticShapeComponent {
            half_extents,
            ..AcousticShapeComponent::default()
        };
        let mut transform = [0.0; 16];
        transform[0] = 1.0;
        transform[5] = 1.0;
        transform[10] = 1.0;
        transform[15] = 1.0;
        transform[12..15].copy_from_slice(&center);
        let (vertices, triangles) = triangulate(&shape, &transform);
        MeshData {
            material_indices: vec![0; triangles.len()],
            vertices,
            triangles,
            materials: vec![engine_scene::AcousticMaterialPreset::Concrete.properties()],
        }
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_wall_between_source_and_listener_lowers_the_level() {
        let _test_guard = crate::steam_audio_test_guard();
        let context = context();
        let mut simulator = SteamSimulator::new(Arc::clone(&context), RATE, 1).unwrap();
        let mut backend = SteamBackend::new(context, RATE, 1).unwrap();
        let sources = [(0, [0.0, 0.0, -6.0])];
        simulator.set_sources(&[0]).unwrap();
        simulator.commit();
        let mut open = Vec::new();
        simulator.run_direct(LISTENER, &sources, &mut open);

        simulator
            .add_mesh(&slab([0.0, 0.0, -3.0], [5.0, 5.0, 0.2]))
            .unwrap();
        simulator.commit();
        let mut walled = Vec::new();
        simulator.run_direct(LISTENER, &sources, &mut walled);
        let (open, walled) = (open[0].1, walled[0].1);

        let input: [f32; ACOUSTIC_BLOCK_FRAMES] = std::array::from_fn(|frame| {
            (std::f32::consts::TAU * 440.0 * frame as f32 / RATE as f32).sin()
        });
        let level = |backend: &mut SteamBackend, params: &DirectParams| {
            let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
            for _ in 0..4 {
                backend.process_voice(
                    0,
                    Spatializer::Hrtf,
                    [0.0, 0.0, -1.0],
                    params,
                    &input,
                    &mut output,
                );
            }
            backend.reset_slot(0);
            rms(&output)
        };
        let open_level = level(&mut backend, &open);
        let walled_level = level(&mut backend, &walled);
        eprintln!(
            "open: occlusion {} level {open_level}; wall: occlusion {} transmission {:?} level {walled_level}",
            open.occlusion, walled.occlusion, walled.transmission
        );
        assert!(
            open.occlusion > 0.9,
            "open path occlusion {}",
            open.occlusion
        );
        assert!(
            walled.occlusion < 0.1,
            "wall occlusion {}",
            walled.occlusion
        );
        assert!(walled_level < open_level * 0.5);
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_closed_room_produces_a_reverb_tail() {
        let _test_guard = crate::steam_audio_test_guard();
        let context = context();
        let mut simulator = SteamSimulator::new(Arc::clone(&context), RATE, 1).unwrap();
        let mut backend = SteamBackend::new(context, RATE, 1).unwrap();
        // 10 m x 4 m x 10 m room around the listener.
        for (center, half) in [
            ([0.0, -2.0, 0.0], [5.0, 0.1, 5.0]),
            ([0.0, 2.0, 0.0], [5.0, 0.1, 5.0]),
            ([-5.0, 0.0, 0.0], [0.1, 2.0, 5.0]),
            ([5.0, 0.0, 0.0], [0.1, 2.0, 5.0]),
            ([0.0, 0.0, -5.0], [5.0, 2.0, 0.1]),
            ([0.0, 0.0, 5.0], [5.0, 2.0, 0.1]),
        ] {
            simulator.add_mesh(&slab(center, half)).unwrap();
        }
        simulator.commit();
        let mut ir = None;
        for _ in 0..4 {
            ir = simulator.run_reflections(LISTENER);
        }
        let (pointer, num_channels, ir_size) = ir.expect("reflections produce an IR");
        let ir = ReverbIr {
            ir: pointer,
            num_channels,
            ir_size,
            serial: 1,
            device_generation: 1,
            epoch: Default::default(),
        };
        let axes = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
        let mut impulse = [0.0; ACOUSTIC_BLOCK_FRAMES];
        impulse[0] = 1.0;
        let silence = [0.0; ACOUSTIC_BLOCK_FRAMES];
        let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        backend.process_reverb(&ir, Spatializer::Hrtf, axes, &impulse, &mut output);
        let mut tail = Vec::new();
        // The tail 50..500 ms after the impulse.
        for block in 1..94 {
            backend.process_reverb(&ir, Spatializer::Hrtf, axes, &silence, &mut output);
            if block >= 10 {
                tail.extend_from_slice(&output);
            }
        }
        let tail_rms = rms(&tail);
        eprintln!("room IR {num_channels}x{ir_size}, tail rms {tail_rms}");
        assert_eq!((num_channels, ir_size), (4, RATE as i32));
        assert!(tail_rms > 1e-6, "tail rms {tail_rms}");
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_baked_room_roundtrip_produces_a_reverb_tail() {
        let _test_guard = crate::steam_audio_test_guard();
        let library = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
        let mut shapes = Vec::new();
        for (index, (center, half_extents)) in [
            ([0.0, -1.5, 0.0], [2.0, 0.1, 2.0]),
            ([0.0, 1.5, 0.0], [2.0, 0.1, 2.0]),
            ([-2.0, 0.0, 0.0], [0.1, 1.5, 2.0]),
            ([2.0, 0.0, 0.0], [0.1, 1.5, 2.0]),
            ([0.0, 0.0, -2.0], [2.0, 1.5, 0.1]),
            ([0.0, 0.0, 2.0], [2.0, 1.5, 0.1]),
        ]
        .into_iter()
        .enumerate()
        {
            let shape = AcousticShapeComponent {
                half_extents,
                group: "room".to_owned(),
                role: Some(AcousticShapeRole::Detail),
                ..AcousticShapeComponent::default()
            };
            shapes.push(AcousticBakeShape {
                geometry: AcousticShapeInstance {
                    object: ObjectHandle::from_abi(index as u64 + 1).unwrap(),
                    instance: None,
                    shape,
                    placement: far_placement(center),
                },
                material: engine_scene::AcousticMaterialAsset::default(),
            });
        }
        let inputs = AcousticBakeInputs {
            shapes,
            probes: vec![AcousticBakeProbeVolume {
                object: ObjectHandle::from_abi(7).unwrap(),
                component: AcousticProbesComponent {
                    half_extents: [1.5, 1.0, 1.5],
                    spacing: 2.0,
                    height: 1.2,
                },
                placement: far_placement([0.0; 3]),
            }],
            settings: AcousticBakeSettings::default(),
        };

        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let directory =
            std::env::temp_dir().join(format!("rve-steam-bake-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let scene_path = directory.join("room.rvescene");
        let baked_path = directory.join("room.rveacoustics");
        let cancellation = AcousticBakeCancellation::new();
        assert!(
            bake_acoustics_to_file(
                &scene_path,
                std::path::Path::new(&library),
                &inputs,
                &cancellation,
                |_| {},
                || true,
            )
            .unwrap()
        );
        let serialized_file = std::fs::read(&baked_path).unwrap();
        let decoded =
            crate::acoustic_bake::BakedAcoustics::decode(&serialized_file, inputs.input_hash())
                .unwrap();
        assert!(!decoded.batches().is_empty(), "bake contains a probe batch");
        assert_eq!(decoded.batches()[0].origin, FAR_SECTOR);

        let context = context();
        let mut simulator = SteamSimulator::new(Arc::clone(&context), RATE, 1).unwrap();
        let mut backend = SteamBackend::new(context, RATE, 1).unwrap();
        let mut roles = std::collections::HashMap::new();
        roles.insert(
            AcousticGroupKey {
                instance: None,
                name: "room".to_owned(),
            },
            AcousticShapeRole::Detail,
        );
        for mesh in bake_meshes(&inputs, &roles, FAR_SECTOR) {
            simulator.add_mesh(&mesh).unwrap();
        }
        simulator.commit();
        simulator
            .set_baked_probe_batch(Some(&decoded.batches()[0].data))
            .unwrap();
        simulator.commit();
        let mut ir = None;
        for _ in 0..4 {
            ir = simulator.run_reflections(LISTENER);
        }
        let (pointer, num_channels, ir_size) = ir.expect("baked reflections produce an IR");
        let ir = ReverbIr {
            ir: pointer,
            num_channels,
            ir_size,
            serial: 1,
            device_generation: 1,
            epoch: Default::default(),
        };
        let axes = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]);
        let mut impulse = [0.0; ACOUSTIC_BLOCK_FRAMES];
        impulse[0] = 1.0;
        let silence = [0.0; ACOUSTIC_BLOCK_FRAMES];
        let mut output = [0.0; ACOUSTIC_BLOCK_FRAMES * 2];
        backend.process_reverb(&ir, Spatializer::Hrtf, axes, &impulse, &mut output);
        let mut tail = Vec::new();
        for block in 1..94 {
            backend.process_reverb(&ir, Spatializer::Hrtf, axes, &silence, &mut output);
            if block >= 10 {
                tail.extend_from_slice(&output);
            }
        }
        let tail_rms = rms(&tail);
        eprintln!("baked room IR {num_channels}x{ir_size}, tail rms {tail_rms}");
        assert!(tail_rms > 1e-6, "baked tail rms {tail_rms}");
        std::fs::remove_dir_all(directory).unwrap();
    }
}
