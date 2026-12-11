use super::ffi::*;
use libloading::Library;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::Path;

// Hashes from the official Steam Audio 4.8.1 SDK archive:
// steamaudio/lib/windows-x64/phonon.dll and steamaudio/lib/osx/libphonon.dylib.
pub(crate) const WINDOWS_X64_SHA256: &str =
    "ca3dbc01dbc24492717011e80f6a51404ca143ae344ca660971d2c983f1e058d";
pub(crate) const MACOS_UNIVERSAL_SHA256: &str =
    "7cedf26c7e1fdb378971989236c52af6723246226381f14da855a028f142f92c";

pub(crate) struct SteamApi {
    pub(crate) context_create: IplContextCreateFn,
    pub(crate) context_release: IplContextReleaseFn,
    pub(crate) audio_buffer_allocate: IplAudioBufferAllocateFn,
    pub(crate) audio_buffer_free: IplAudioBufferFreeFn,
    pub(crate) hrtf_create: IplHrtfCreateFn,
    pub(crate) hrtf_release: IplHrtfReleaseFn,
    pub(crate) binaural_effect_create: IplBinauralEffectCreateFn,
    pub(crate) binaural_effect_release: IplBinauralEffectReleaseFn,
    pub(crate) binaural_effect_reset: IplBinauralEffectResetFn,
    pub(crate) binaural_effect_apply: IplBinauralEffectApplyFn,
    pub(crate) direct_effect_create: IplDirectEffectCreateFn,
    pub(crate) direct_effect_release: IplDirectEffectReleaseFn,
    pub(crate) direct_effect_reset: IplDirectEffectResetFn,
    pub(crate) direct_effect_apply: IplDirectEffectApplyFn,
    pub(crate) panning_effect_create: IplPanningEffectCreateFn,
    pub(crate) panning_effect_release: IplPanningEffectReleaseFn,
    pub(crate) panning_effect_reset: IplPanningEffectResetFn,
    pub(crate) panning_effect_apply: IplPanningEffectApplyFn,
    pub(crate) reflection_effect_create: IplReflectionEffectCreateFn,
    pub(crate) reflection_effect_release: IplReflectionEffectReleaseFn,
    pub(crate) reflection_effect_reset: IplReflectionEffectResetFn,
    pub(crate) reflection_effect_apply: IplReflectionEffectApplyFn,
    pub(crate) reflection_mixer_create: IplReflectionMixerCreateFn,
    pub(crate) reflection_mixer_release: IplReflectionMixerReleaseFn,
    pub(crate) reflection_mixer_reset: IplReflectionMixerResetFn,
    pub(crate) reflection_mixer_apply: IplReflectionMixerApplyFn,
    pub(crate) ambisonics_decode_effect_create: IplAmbisonicsDecodeEffectCreateFn,
    pub(crate) ambisonics_decode_effect_release: IplAmbisonicsDecodeEffectReleaseFn,
    pub(crate) ambisonics_decode_effect_reset: IplAmbisonicsDecodeEffectResetFn,
    pub(crate) ambisonics_decode_effect_apply: IplAmbisonicsDecodeEffectApplyFn,
    pub(crate) scene_create: IplSceneCreateFn,
    pub(crate) scene_release: IplSceneReleaseFn,
    pub(crate) scene_commit: IplSceneCommitFn,
    pub(crate) static_mesh_create: IplStaticMeshCreateFn,
    pub(crate) static_mesh_release: IplStaticMeshReleaseFn,
    pub(crate) static_mesh_add: IplStaticMeshAddFn,
    pub(crate) static_mesh_remove: IplStaticMeshRemoveFn,
    pub(crate) simulator_create: IplSimulatorCreateFn,
    pub(crate) simulator_release: IplSimulatorReleaseFn,
    pub(crate) simulator_set_scene: IplSimulatorSetSceneFn,
    pub(crate) simulator_add_probe_batch: IplSimulatorAddProbeBatchFn,
    pub(crate) simulator_remove_probe_batch: IplSimulatorRemoveProbeBatchFn,
    pub(crate) simulator_set_shared_inputs: IplSimulatorSetSharedInputsFn,
    pub(crate) simulator_commit: IplSimulatorCommitFn,
    pub(crate) simulator_run_direct: IplSimulatorRunFn,
    pub(crate) simulator_run_reflections: IplSimulatorRunFn,
    pub(crate) source_create: IplSourceCreateFn,
    pub(crate) source_release: IplSourceReleaseFn,
    pub(crate) source_add: IplSourceAddFn,
    pub(crate) source_remove: IplSourceRemoveFn,
    pub(crate) source_set_inputs: IplSourceSetInputsFn,
    pub(crate) source_get_outputs: IplSourceGetOutputsFn,
    pub(crate) probe_array_create: IplProbeArrayCreateFn,
    pub(crate) probe_array_release: IplProbeArrayReleaseFn,
    pub(crate) probe_array_generate_probes: IplProbeArrayGenerateProbesFn,
    pub(crate) probe_array_get_num_probes: IplProbeArrayGetNumProbesFn,
    pub(crate) probe_array_get_probe: IplProbeArrayGetProbeFn,
    pub(crate) probe_batch_create: IplProbeBatchCreateFn,
    pub(crate) probe_batch_release: IplProbeBatchReleaseFn,
    pub(crate) probe_batch_load: IplProbeBatchLoadFn,
    pub(crate) probe_batch_save: IplProbeBatchSaveFn,
    pub(crate) probe_batch_get_num_probes: IplProbeBatchGetNumProbesFn,
    pub(crate) probe_batch_add_probe: IplProbeBatchAddProbeFn,
    pub(crate) probe_batch_add_probe_array: IplProbeBatchAddProbeArrayFn,
    pub(crate) probe_batch_remove_probe: IplProbeBatchRemoveProbeFn,
    pub(crate) probe_batch_commit: IplProbeBatchCommitFn,
    pub(crate) probe_batch_remove_data: IplProbeBatchRemoveDataFn,
    pub(crate) probe_batch_get_data_size: IplProbeBatchGetDataSizeFn,
    pub(crate) probe_batch_get_energy_field: IplProbeBatchGetEnergyFieldFn,
    pub(crate) probe_batch_get_reverb: IplProbeBatchGetReverbFn,
    pub(crate) reflections_baker_bake: IplReflectionsBakerBakeFn,
    pub(crate) reflections_baker_cancel_bake: IplReflectionsBakerCancelBakeFn,
    pub(crate) serialized_object_create: IplSerializedObjectCreateFn,
    pub(crate) serialized_object_release: IplSerializedObjectReleaseFn,
    pub(crate) serialized_object_get_size: IplSerializedObjectGetSizeFn,
    pub(crate) serialized_object_get_data: IplSerializedObjectGetDataFn,
    _library: Library,
}

impl SteamApi {
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let absolute_path = validate_library_file(path)?;
        Self::load_verified(&absolute_path)
    }

    fn load_with_expected_sha256(path: &Path, expected_sha256: &str) -> Result<Self, String> {
        let absolute_path = resolve_library_path(path)?;
        let actual_sha256 = sha256_file(&absolute_path)?;
        if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
            return Err(format!(
                "Steam Audio library {} has SHA-256 {actual_sha256}; expected {expected_sha256}",
                absolute_path.display()
            ));
        }

        Self::load_verified(&absolute_path)
    }

    fn load_verified(absolute_path: &Path) -> Result<Self, String> {
        // SAFETY: the caller opts into loading a binary whose digest matches the SDK version
        // accepted by this module. All required entry points are checked before returning.
        let library = unsafe { Library::new(absolute_path) }.map_err(|error| {
            format!(
                "failed to load Steam Audio library {}: {error}",
                absolute_path.display()
            )
        })?;

        macro_rules! symbol {
            ($name:literal, $type:ty) => {
                load_symbol::<$type>(&library, $name)?
            };
        }

        Ok(Self {
            context_create: symbol!("iplContextCreate", IplContextCreateFn),
            context_release: symbol!("iplContextRelease", IplContextReleaseFn),
            audio_buffer_allocate: symbol!("iplAudioBufferAllocate", IplAudioBufferAllocateFn),
            audio_buffer_free: symbol!("iplAudioBufferFree", IplAudioBufferFreeFn),
            hrtf_create: symbol!("iplHRTFCreate", IplHrtfCreateFn),
            hrtf_release: symbol!("iplHRTFRelease", IplHrtfReleaseFn),
            binaural_effect_create: symbol!("iplBinauralEffectCreate", IplBinauralEffectCreateFn),
            binaural_effect_release: symbol!(
                "iplBinauralEffectRelease",
                IplBinauralEffectReleaseFn
            ),
            binaural_effect_reset: symbol!("iplBinauralEffectReset", IplBinauralEffectResetFn),
            binaural_effect_apply: symbol!("iplBinauralEffectApply", IplBinauralEffectApplyFn),
            direct_effect_create: symbol!("iplDirectEffectCreate", IplDirectEffectCreateFn),
            direct_effect_release: symbol!("iplDirectEffectRelease", IplDirectEffectReleaseFn),
            direct_effect_reset: symbol!("iplDirectEffectReset", IplDirectEffectResetFn),
            direct_effect_apply: symbol!("iplDirectEffectApply", IplDirectEffectApplyFn),
            panning_effect_create: symbol!("iplPanningEffectCreate", IplPanningEffectCreateFn),
            panning_effect_release: symbol!("iplPanningEffectRelease", IplPanningEffectReleaseFn),
            panning_effect_reset: symbol!("iplPanningEffectReset", IplPanningEffectResetFn),
            panning_effect_apply: symbol!("iplPanningEffectApply", IplPanningEffectApplyFn),
            reflection_effect_create: symbol!(
                "iplReflectionEffectCreate",
                IplReflectionEffectCreateFn
            ),
            reflection_effect_release: symbol!(
                "iplReflectionEffectRelease",
                IplReflectionEffectReleaseFn
            ),
            reflection_effect_reset: symbol!(
                "iplReflectionEffectReset",
                IplReflectionEffectResetFn
            ),
            reflection_effect_apply: symbol!(
                "iplReflectionEffectApply",
                IplReflectionEffectApplyFn
            ),
            reflection_mixer_create: symbol!(
                "iplReflectionMixerCreate",
                IplReflectionMixerCreateFn
            ),
            reflection_mixer_release: symbol!(
                "iplReflectionMixerRelease",
                IplReflectionMixerReleaseFn
            ),
            reflection_mixer_reset: symbol!("iplReflectionMixerReset", IplReflectionMixerResetFn),
            reflection_mixer_apply: symbol!("iplReflectionMixerApply", IplReflectionMixerApplyFn),
            ambisonics_decode_effect_create: symbol!(
                "iplAmbisonicsDecodeEffectCreate",
                IplAmbisonicsDecodeEffectCreateFn
            ),
            ambisonics_decode_effect_release: symbol!(
                "iplAmbisonicsDecodeEffectRelease",
                IplAmbisonicsDecodeEffectReleaseFn
            ),
            ambisonics_decode_effect_reset: symbol!(
                "iplAmbisonicsDecodeEffectReset",
                IplAmbisonicsDecodeEffectResetFn
            ),
            ambisonics_decode_effect_apply: symbol!(
                "iplAmbisonicsDecodeEffectApply",
                IplAmbisonicsDecodeEffectApplyFn
            ),
            scene_create: symbol!("iplSceneCreate", IplSceneCreateFn),
            scene_release: symbol!("iplSceneRelease", IplSceneReleaseFn),
            scene_commit: symbol!("iplSceneCommit", IplSceneCommitFn),
            static_mesh_create: symbol!("iplStaticMeshCreate", IplStaticMeshCreateFn),
            static_mesh_release: symbol!("iplStaticMeshRelease", IplStaticMeshReleaseFn),
            static_mesh_add: symbol!("iplStaticMeshAdd", IplStaticMeshAddFn),
            static_mesh_remove: symbol!("iplStaticMeshRemove", IplStaticMeshRemoveFn),
            simulator_create: symbol!("iplSimulatorCreate", IplSimulatorCreateFn),
            simulator_release: symbol!("iplSimulatorRelease", IplSimulatorReleaseFn),
            simulator_set_scene: symbol!("iplSimulatorSetScene", IplSimulatorSetSceneFn),
            simulator_add_probe_batch: symbol!(
                "iplSimulatorAddProbeBatch",
                IplSimulatorAddProbeBatchFn
            ),
            simulator_remove_probe_batch: symbol!(
                "iplSimulatorRemoveProbeBatch",
                IplSimulatorRemoveProbeBatchFn
            ),
            simulator_set_shared_inputs: symbol!(
                "iplSimulatorSetSharedInputs",
                IplSimulatorSetSharedInputsFn
            ),
            simulator_commit: symbol!("iplSimulatorCommit", IplSimulatorCommitFn),
            simulator_run_direct: symbol!("iplSimulatorRunDirect", IplSimulatorRunFn),
            simulator_run_reflections: symbol!("iplSimulatorRunReflections", IplSimulatorRunFn),
            source_create: symbol!("iplSourceCreate", IplSourceCreateFn),
            source_release: symbol!("iplSourceRelease", IplSourceReleaseFn),
            source_add: symbol!("iplSourceAdd", IplSourceAddFn),
            source_remove: symbol!("iplSourceRemove", IplSourceRemoveFn),
            source_set_inputs: symbol!("iplSourceSetInputs", IplSourceSetInputsFn),
            source_get_outputs: symbol!("iplSourceGetOutputs", IplSourceGetOutputsFn),
            probe_array_create: symbol!("iplProbeArrayCreate", IplProbeArrayCreateFn),
            probe_array_release: symbol!("iplProbeArrayRelease", IplProbeArrayReleaseFn),
            probe_array_generate_probes: symbol!(
                "iplProbeArrayGenerateProbes",
                IplProbeArrayGenerateProbesFn
            ),
            probe_array_get_num_probes: symbol!(
                "iplProbeArrayGetNumProbes",
                IplProbeArrayGetNumProbesFn
            ),
            probe_array_get_probe: symbol!("iplProbeArrayGetProbe", IplProbeArrayGetProbeFn),
            probe_batch_create: symbol!("iplProbeBatchCreate", IplProbeBatchCreateFn),
            probe_batch_release: symbol!("iplProbeBatchRelease", IplProbeBatchReleaseFn),
            probe_batch_load: symbol!("iplProbeBatchLoad", IplProbeBatchLoadFn),
            probe_batch_save: symbol!("iplProbeBatchSave", IplProbeBatchSaveFn),
            probe_batch_get_num_probes: symbol!(
                "iplProbeBatchGetNumProbes",
                IplProbeBatchGetNumProbesFn
            ),
            probe_batch_add_probe: symbol!("iplProbeBatchAddProbe", IplProbeBatchAddProbeFn),
            probe_batch_add_probe_array: symbol!(
                "iplProbeBatchAddProbeArray",
                IplProbeBatchAddProbeArrayFn
            ),
            probe_batch_remove_probe: symbol!(
                "iplProbeBatchRemoveProbe",
                IplProbeBatchRemoveProbeFn
            ),
            probe_batch_commit: symbol!("iplProbeBatchCommit", IplProbeBatchCommitFn),
            probe_batch_remove_data: symbol!("iplProbeBatchRemoveData", IplProbeBatchRemoveDataFn),
            probe_batch_get_data_size: symbol!(
                "iplProbeBatchGetDataSize",
                IplProbeBatchGetDataSizeFn
            ),
            probe_batch_get_energy_field: symbol!(
                "iplProbeBatchGetEnergyField",
                IplProbeBatchGetEnergyFieldFn
            ),
            probe_batch_get_reverb: symbol!("iplProbeBatchGetReverb", IplProbeBatchGetReverbFn),
            reflections_baker_bake: symbol!("iplReflectionsBakerBake", IplReflectionsBakerBakeFn),
            reflections_baker_cancel_bake: symbol!(
                "iplReflectionsBakerCancelBake",
                IplReflectionsBakerCancelBakeFn
            ),
            serialized_object_create: symbol!(
                "iplSerializedObjectCreate",
                IplSerializedObjectCreateFn
            ),
            serialized_object_release: symbol!(
                "iplSerializedObjectRelease",
                IplSerializedObjectReleaseFn
            ),
            serialized_object_get_size: symbol!(
                "iplSerializedObjectGetSize",
                IplSerializedObjectGetSizeFn
            ),
            serialized_object_get_data: symbol!(
                "iplSerializedObjectGetData",
                IplSerializedObjectGetDataFn
            ),
            _library: library,
        })
    }
}

pub(crate) fn validate_library(path: &Path) -> Result<(), String> {
    validate_library_file(path).map(|_| ())
}

fn validate_library_file(path: &Path) -> Result<std::path::PathBuf, String> {
    let expected_sha256 = expected_sha256_for_current_platform()?;
    let absolute_path = resolve_library_path(path)?;
    let actual_sha256 = sha256_file(&absolute_path)?;
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(format!(
            "Steam Audio library {} has SHA-256 {actual_sha256}; expected {expected_sha256}",
            absolute_path.display()
        ));
    }
    Ok(absolute_path)
}

fn resolve_library_path(path: &Path) -> Result<std::path::PathBuf, String> {
    std::path::absolute(path).map_err(|error| {
        format!(
            "failed to resolve Steam Audio library {}: {error}",
            path.display()
        )
    })
}

fn load_symbol<T: Copy>(library: &Library, name: &str) -> Result<T, String> {
    let symbol_name = format!("{name}\0");
    // SAFETY: each requested symbol type is copied from the matching Steam Audio 4.8.1
    // declaration in phonon.h. The owning Library is retained in SteamApi.
    let symbol = unsafe { library.get::<T>(symbol_name.as_bytes()) }
        .map_err(|error| format!("Steam Audio symbol {name} is unavailable: {error}"))?;
    Ok(*symbol)
}

fn expected_sha256_for_current_platform() -> Result<&'static str, String> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        return Ok(WINDOWS_X64_SHA256);
    }

    #[cfg(target_os = "macos")]
    {
        return Ok(MACOS_UNIVERSAL_SHA256);
    }

    #[allow(unreachable_code)]
    Err("Steam Audio 4.8.1 is supported only on Windows x64 and macOS".to_owned())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|error| {
        format!(
            "failed to read Steam Audio library {}: {error}",
            path.display()
        )
    })?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let bytes_read = file.read(&mut buffer).map_err(|error| {
            format!(
                "failed to hash Steam Audio library {}: {error}",
                path.display()
            )
        })?;
        if bytes_read == 0 {
            break;
        }
        hasher.update(&buffer[..bytes_read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static NEXT_TEMPORARY_DIRECTORY: AtomicU64 = AtomicU64::new(0);

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new(label: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("system clock is after Unix epoch")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "rve-steam-audio-{label}-{}-{nonce}-{}",
                std::process::id(),
                NEXT_TEMPORARY_DIRECTORY.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&path).expect("unique temporary directory can be created");
            Self(path)
        }

        fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[cfg(target_os = "windows")]
    fn system_library_path() -> PathBuf {
        PathBuf::from(std::env::var_os("SystemRoot").expect("SystemRoot is set"))
            .join("System32")
            .join("version.dll")
    }

    #[cfg(target_os = "windows")]
    fn copied_system_library(label: &str) -> (TemporaryDirectory, PathBuf) {
        let directory = TemporaryDirectory::new(label);
        let path = directory.file("version.dll");
        std::fs::copy(system_library_path(), &path).expect("system DLL can be copied");
        (directory, path)
    }

    #[test]
    fn missing_library_returns_a_read_error() {
        let directory = TemporaryDirectory::new("missing");
        let path = directory.file("missing.dll");
        let result = SteamApi::load_with_expected_sha256(&path, WINDOWS_X64_SHA256);

        let error = result.err().expect("missing library must be rejected");
        assert!(error.contains("failed to read Steam Audio library"));
        assert!(error.contains(&path.display().to_string()));
    }

    #[test]
    fn wrong_library_hash_returns_an_error_without_loading_symbols() {
        let directory = TemporaryDirectory::new("wrong-hash");
        let path = directory.file("wrong-hash.dll");
        std::fs::write(&path, b"not the official Steam Audio library")
            .expect("temporary library file is writable");
        let result = SteamApi::load_with_expected_sha256(&path, WINDOWS_X64_SHA256);

        let error = result
            .err()
            .expect("a non-Steam-Audio file must be rejected");
        assert!(error.contains("SHA-256"));
        assert!(error.contains("expected"));
    }

    #[test]
    fn file_hash_is_sha256() {
        let directory = TemporaryDirectory::new("sha256");
        let path = directory.file("hash.bin");
        std::fs::write(&path, b"abc").expect("temporary hash input is writable");
        let result = sha256_file(&path);

        let hash = result.expect("temporary file can be hashed");
        assert_eq!(
            hash,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn relative_library_path_is_resolved_from_the_current_directory() {
        let relative = Path::new("Engine/phonon.dll");
        let expected = std::env::current_dir().unwrap().join(relative);

        assert_eq!(resolve_library_path(relative).unwrap(), expected);
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn copied_system_library_is_hashed_and_loaded_from_the_same_absolute_file() {
        let (_directory, path) = copied_system_library("absolute");
        let expected_sha256 = sha256_file(&path).expect("system library can be hashed");

        let result = SteamApi::load_with_expected_sha256(&path, &expected_sha256);

        let error = result
            .err()
            .expect("system library must load before its missing Steam Audio symbol is reported");
        assert!(error.contains("Steam Audio symbol iplContextCreate is unavailable"));
    }

    #[test]
    #[ignore = "requires the official Steam Audio 4.8.1 library in RVE_STEAM_AUDIO_LIB"]
    fn steam_audio_4_8_1_context_hrtf_direct_and_binaural_smoke() {
        let _test_guard = crate::steam_audio_test_guard();
        use std::f32::consts::TAU;
        use std::ptr;
        use std::slice;

        let library_path = std::env::var_os("RVE_STEAM_AUDIO_LIB")
            .expect("set RVE_STEAM_AUDIO_LIB to the official Steam Audio 4.8.1 library");
        let api = SteamApi::load(Path::new(&library_path)).expect("load verified Steam Audio");

        let mut context = ptr::null_mut();
        let mut context_settings = IPLContextSettings {
            version: STEAMAUDIO_VERSION,
            log_callback: None,
            allocate_callback: None,
            free_callback: None,
            simd_level: IPLSIMDLevel::IPL_SIMDLEVEL_AVX512,
            flags: 0,
        };
        let status = unsafe { (api.context_create)(&mut context_settings, &mut context) };
        assert_eq!(status, IPL_STATUS_SUCCESS);
        assert!(!context.is_null());

        let mut audio_settings = IPLAudioSettings {
            sampling_rate: 48_000,
            frame_size: 256,
        };
        let mut hrtf = ptr::null_mut();
        let mut hrtf_settings = IPLHRTFSettings {
            hrtf_type: IPLHRTFType::IPL_HRTFTYPE_DEFAULT,
            sofa_file_name: ptr::null(),
            sofa_data: ptr::null(),
            sofa_data_size: 0,
            volume: 1.0,
            norm_type: IPLHRTFNormType::IPL_HRTFNORMTYPE_RMS,
        };
        let status = unsafe {
            (api.hrtf_create)(context, &mut audio_settings, &mut hrtf_settings, &mut hrtf)
        };
        assert_eq!(status, IPL_STATUS_SUCCESS);
        assert!(!hrtf.is_null());

        let mut direct = ptr::null_mut();
        let mut direct_settings = IPLDirectEffectSettings { num_channels: 1 };
        let status = unsafe {
            (api.direct_effect_create)(
                context,
                &mut audio_settings,
                &mut direct_settings,
                &mut direct,
            )
        };
        assert_eq!(status, IPL_STATUS_SUCCESS);
        assert!(!direct.is_null());

        let mut binaural = ptr::null_mut();
        let mut binaural_settings = IPLBinauralEffectSettings { hrtf };
        let status = unsafe {
            (api.binaural_effect_create)(
                context,
                &mut audio_settings,
                &mut binaural_settings,
                &mut binaural,
            )
        };
        assert_eq!(status, IPL_STATUS_SUCCESS);
        assert!(!binaural.is_null());

        let mut input = IPLAudioBuffer {
            num_channels: 0,
            num_samples: 0,
            data: ptr::null_mut(),
        };
        let mut direct_output = IPLAudioBuffer {
            num_channels: 0,
            num_samples: 0,
            data: ptr::null_mut(),
        };
        let mut binaural_output = IPLAudioBuffer {
            num_channels: 0,
            num_samples: 0,
            data: ptr::null_mut(),
        };
        assert_eq!(
            unsafe { (api.audio_buffer_allocate)(context, 1, 256, &mut input) },
            IPL_STATUS_SUCCESS
        );
        assert_eq!(
            unsafe { (api.audio_buffer_allocate)(context, 1, 256, &mut direct_output) },
            IPL_STATUS_SUCCESS
        );
        assert_eq!(
            unsafe { (api.audio_buffer_allocate)(context, 2, 256, &mut binaural_output) },
            IPL_STATUS_SUCCESS
        );
        assert!(!input.data.is_null());
        assert!(!direct_output.data.is_null());
        assert!(!binaural_output.data.is_null());

        let input_samples = unsafe { slice::from_raw_parts_mut(*input.data, 256) };
        for (index, sample) in input_samples.iter_mut().enumerate() {
            *sample = (TAU * 440.0 * index as f32 / audio_settings.sampling_rate as f32).sin();
        }

        let mut direct_params = IPLDirectEffectParams {
            flags: IPL_DIRECTEFFECTFLAGS_APPLYDISTANCEATTENUATION,
            transmission_type: IPL_TRANSMISSIONTYPE_FREQDEPENDENT,
            distance_attenuation: 1.0,
            air_absorption: [1.0; IPL_NUM_BANDS],
            directivity: 1.0,
            occlusion: 1.0,
            transmission: [1.0; IPL_NUM_BANDS],
        };
        let direct_state = unsafe {
            (api.direct_effect_apply)(direct, &mut direct_params, &mut input, &mut direct_output)
        };
        assert!(
            matches!(
                direct_state,
                IPL_AUDIOEFFECTSTATE_TAILREMAINING | IPL_AUDIOEFFECTSTATE_TAILCOMPLETE
            ),
            "unexpected direct effect state: {direct_state:?}"
        );

        let mut binaural_params = IPLBinauralEffectParams {
            direction: IPLVector3 {
                x: 1.0,
                y: 0.0,
                z: 0.0,
            },
            interpolation: IPLHRTFInterpolation::IPL_HRTFINTERPOLATION_BILINEAR,
            spatial_blend: 1.0,
            hrtf,
            peak_delays: ptr::null_mut(),
        };
        let binaural_state = unsafe {
            (api.binaural_effect_apply)(
                binaural,
                &mut binaural_params,
                &mut direct_output,
                &mut binaural_output,
            )
        };
        assert!(
            matches!(
                binaural_state,
                IPL_AUDIOEFFECTSTATE_TAILREMAINING | IPL_AUDIOEFFECTSTATE_TAILCOMPLETE
            ),
            "unexpected binaural effect state: {binaural_state:?}"
        );

        let mut peak = 0.0_f32;
        for channel in 0..binaural_output.num_channels as usize {
            let samples = unsafe { slice::from_raw_parts(*binaural_output.data.add(channel), 256) };
            assert!(samples.iter().all(|sample| sample.is_finite()));
            peak = peak.max(
                samples
                    .iter()
                    .map(|sample| sample.abs())
                    .fold(0.0, f32::max),
            );
        }
        assert!(peak > 1.0e-6, "binaural output is silent");

        unsafe {
            (api.audio_buffer_free)(context, &mut binaural_output);
            (api.audio_buffer_free)(context, &mut direct_output);
            (api.audio_buffer_free)(context, &mut input);
            (api.binaural_effect_release)(&mut binaural);
            (api.direct_effect_release)(&mut direct);
            (api.hrtf_release)(&mut hrtf);
            (api.context_release)(&mut context);
        }
    }
}
