mod benchmark;
mod content;
mod debug_overlay;
mod physics;
mod projectors;
mod scene;
mod terrain_scene;

use benchmark::{
    BenchmarkOptions, BenchmarkRecorder, DEFAULT_WARMUP_FRAMES, MAX_MEASURED_FRAMES, Observation,
    RunSettings, validate_output_path,
};
use content::Content;
use debug_overlay::DebugOverlay;
use engine_assets::{ASSETS_DIR, AssetError, Assets};
use engine_core::Time;
use engine_files::VirtualPath;
use engine_project::{BootstrapConfig, BootstrapPresentMode, BootstrapReflexMode};
use engine_render::{
    AntiAliasing as RenderAntiAliasing, ColorLutId, DebugView, DrawCommand, DrawStats,
    EnvironmentId, EnvironmentSource, Exposure, FogQuality, FogVolume, Frame, FrameCamera,
    FrameEnvironment, FrameProfile, FrameStatus, LatencyHandle, LatencyMarker, LowLatencyMode,
    Material, MaterialId, MeshId, ParticleBlend, ParticleBurst, ParticleCollision,
    ParticleEmitterDesc, ParticleEmitterFrame, ParticleMeshFrame, ParticleMeshPart,
    ParticleRenderMode, ParticleShape, ParticleSizeKey, PostProcess, ProceduralSky, Renderer,
    RendererConfig, TerrainVariationProjections, TextureColorSpace, TextureId, TextureRole,
    Tonemapper as RenderTonemapper, ViewSettings,
};
use engine_resources::{ResourceConfig, ResourceHandle, ResourceSystem};
use engine_scene::{
    AntiAliasing, CameraSettings, CubeLut, PostProcessSettings, Tonemapper, resolve_post_process,
};
use engine_scene_render::{model_alpha_mode, model_tree_surface};
use engine_window::{PhysicalSize, Window, WindowConfig, WindowHandler, run};
use glam::{Mat4, Vec3};
use physics::{StepStats, StressPhysics};
use scene::{Scene, TerrainCameraMode};
use std::collections::HashMap;
use std::env;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};
use terrain_scene::{TerrainFarMode, TerrainShowcase, TerrainTiling};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const USAGE: &str = "Использование: sandbox [--frames N] [--render-scale S] [--camera-settings /путь.camerasettings] [--post-process /путь.postprocess] [--resize-test] [--scene triangle|cube|shadows|materials|clustered|particles|stress|terrain|projectors] [--model /путь.fbx|/путь.gltf|/путь.glb|/путь.rvetree] [--texture /путь.png] [--environment procedural|/путь.hdr] [--debug-view lit|wireframe|normals|overdraw|lod|cascades] [--terrain-tiling plain|voronoi] [--terrain-variation-projections all|top] [--terrain-camera flyover|flat|slope] [--terrain-far all|mixed] [--fog low|medium|high] [--capture /путь.png] [--debug-overlay] [--no-bindless] [--benchmark-json /путь.json] [--warmup-frames N]";
const RESIZE_SIZE: PhysicalSize<u32> = PhysicalSize::new(960, 540);
const RESTORE_SIZE: PhysicalSize<u32> = PhysicalSize::new(1280, 720);

struct Options {
    frames: Option<u64>,
    render_scale: Option<f32>,
    camera_settings: Option<String>,
    post_process: Option<String>,
    resize_test: bool,
    scene: Scene,
    /// Путь модели внутри `assets`, например `/model/cube.fbx`.
    model: Option<String>,
    /// Путь PNG внутри `assets`, заменяющий base-color texture сцены или модели.
    texture: Option<String>,
    environment: Option<EnvironmentMode>,
    /// Показывать панель FPS, памяти и загрузки CPU/GPU.
    debug_overlay: bool,
    /// Рисовать материалы обычным путём, даже если GPU поддерживает bindless.
    no_bindless: bool,
    /// Альтернативный вид renderer; применяется к сцене terrain.
    debug_view: DebugView,
    terrain_tiling: TerrainTiling,
    terrain_variation_projections: TerrainVariationProjections,
    terrain_camera: TerrainCameraMode,
    /// Рисовать чанки тирейна по дальним данным.
    terrain_far: Option<TerrainFarMode>,
    /// Объём тумана поверх сцены с этим качеством.
    fog: Option<FogQuality>,
    capture_path: Option<PathBuf>,
    benchmark: Option<BenchmarkOptions>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum EnvironmentMode {
    Procedural,
    Hdr(String),
}

fn parse_args<I, S>(args: I) -> Result<Options, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut args = args.into_iter().map(Into::into);
    let mut frames = None;
    let mut render_scale = None;
    let mut camera_settings = None;
    let mut post_process = None;
    let mut resize_test = false;
    let mut scene = None;
    let mut model = None;
    let mut texture = None;
    let mut environment = None;
    let mut debug_overlay = false;
    let mut no_bindless = false;
    let mut debug_view = None;
    let mut terrain_tiling = None;
    let mut terrain_variation_projections = None;
    let mut terrain_camera = None;
    let mut terrain_far = None;
    let mut fog = None;
    let mut capture_path = None;
    let mut benchmark_json = None;
    let mut warmup_frames = None;
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--frames" => {
                if frames.is_some() {
                    return Err("флаг --frames указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --frames требуется N".to_owned())?;
                let value = value.parse::<u64>().map_err(|_| {
                    "значение --frames должно быть положительным целым u64".to_owned()
                })?;
                if value == 0 {
                    return Err("значение --frames должно быть больше нуля".to_owned());
                }
                frames = Some(value);
            }
            "--render-scale" => {
                if render_scale.is_some() {
                    return Err("флаг --render-scale указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --render-scale требуется S".to_owned())?;
                let value = value
                    .parse::<f32>()
                    .map_err(|_| "значение --render-scale должно быть числом".to_owned())?;
                if !value.is_finite() || value <= 0.0 || value > 1.0 {
                    return Err("--render-scale должен быть конечным числом в (0, 1]".to_owned());
                }
                render_scale = Some(value);
            }
            "--camera-settings" => {
                if camera_settings.is_some() {
                    return Err("флаг --camera-settings указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --camera-settings требуется путь к .camerasettings".to_owned()
                })?;
                let path = VirtualPath::parse(&value)
                    .map_err(|error| format!("некорректный путь --camera-settings: {error}"))?;
                let is_camera_settings = path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("camerasettings"));
                if !is_camera_settings {
                    return Err("--camera-settings должен указывать на .camerasettings".to_owned());
                }
                camera_settings = Some(path.as_str().to_owned());
            }
            "--post-process" => {
                if post_process.is_some() {
                    return Err("флаг --post-process указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --post-process требуется путь к .postprocess".to_owned()
                })?;
                let path = VirtualPath::parse(&value)
                    .map_err(|error| format!("некорректный путь --post-process: {error}"))?;
                let is_post_process = path
                    .as_str()
                    .rsplit('/')
                    .next()
                    .and_then(|name| name.rsplit_once('.'))
                    .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("postprocess"));
                if !is_post_process {
                    return Err("--post-process должен указывать на .postprocess".to_owned());
                }
                post_process = Some(path.as_str().to_owned());
            }
            "--resize-test" => {
                if resize_test {
                    return Err("флаг --resize-test указан повторно".to_owned());
                }
                resize_test = true;
            }
            "--debug-overlay" => {
                if debug_overlay {
                    return Err("флаг --debug-overlay указан повторно".to_owned());
                }
                debug_overlay = true;
            }
            "--no-bindless" => {
                if no_bindless {
                    return Err("флаг --no-bindless указан повторно".to_owned());
                }
                no_bindless = true;
            }
            "--debug-view" => {
                if debug_view.is_some() {
                    return Err("флаг --debug-view указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --debug-view требуется режим".to_owned())?;
                debug_view = Some(match value.as_str() {
                    "lit" => DebugView::Lit,
                    "wireframe" => DebugView::Wireframe,
                    "normals" => DebugView::Normals,
                    "overdraw" => DebugView::Overdraw,
                    "lod" => DebugView::LodLevels,
                    "cascades" => DebugView::ShadowCascades,
                    _ => return Err(format!("неизвестный режим --debug-view: {value}")),
                });
            }
            "--terrain-tiling" => {
                if terrain_tiling.is_some() {
                    return Err("флаг --terrain-tiling указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --terrain-tiling требуется plain или voronoi".to_owned()
                })?;
                terrain_tiling = Some(
                    TerrainTiling::parse(&value)
                        .ok_or_else(|| format!("неизвестный режим --terrain-tiling: {value}"))?,
                );
            }
            "--terrain-variation-projections" => {
                if terrain_variation_projections.is_some() {
                    return Err("флаг --terrain-variation-projections указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --terrain-variation-projections требуется all или top".to_owned()
                })?;
                terrain_variation_projections = Some(match value.as_str() {
                    "all" => TerrainVariationProjections::All,
                    "top" => TerrainVariationProjections::TopOnly,
                    _ => {
                        return Err(format!(
                            "неизвестный режим --terrain-variation-projections: {value}"
                        ));
                    }
                });
            }
            "--fog" => {
                if fog.is_some() {
                    return Err("флаг --fog указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --fog требуется low, medium или high".to_owned())?;
                fog = Some(match value.as_str() {
                    "low" => FogQuality::Low,
                    "medium" => FogQuality::Medium,
                    "high" => FogQuality::High,
                    _ => return Err(format!("неизвестное качество --fog: {value}")),
                });
            }
            "--terrain-camera" => {
                if terrain_camera.is_some() {
                    return Err("флаг --terrain-camera указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --terrain-camera требуется flyover, flat или slope".to_owned()
                })?;
                terrain_camera = Some(
                    TerrainCameraMode::parse(&value)
                        .ok_or_else(|| format!("неизвестный режим --terrain-camera: {value}"))?,
                );
            }
            "--terrain-far" => {
                if terrain_far.is_some() {
                    return Err("флаг --terrain-far указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --terrain-far требуется all или mixed".to_owned())?;
                terrain_far = Some(
                    TerrainFarMode::parse(&value)
                        .ok_or_else(|| format!("неизвестный режим --terrain-far: {value}"))?,
                );
            }
            "--capture" => {
                if capture_path.is_some() {
                    return Err("флаг --capture указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --capture требуется путь к PNG".to_owned())?;
                capture_path = Some(PathBuf::from(value));
            }
            "--scene" => {
                if scene.is_some() {
                    return Err("флаг --scene указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --scene требуется triangle, cube, shadows, materials, clustered, particles, stress или terrain"
                        .to_owned()
                })?;
                scene = Some(Scene::parse(&value).ok_or_else(|| {
                    format!(
                        "неизвестная сцена: {value}; доступны triangle, cube, shadows, materials, clustered, particles, stress и terrain"
                    )
                })?);
            }
            "--model" => {
                if model.is_some() {
                    return Err("флаг --model указан повторно".to_owned());
                }
                model = Some(
                    args.next()
                        .ok_or_else(|| "после --model требуется путь в assets".to_owned())?,
                );
            }
            "--texture" => {
                if texture.is_some() {
                    return Err("флаг --texture указан повторно".to_owned());
                }
                texture = Some(
                    args.next()
                        .ok_or_else(|| "после --texture требуется путь в assets".to_owned())?,
                );
            }
            "--environment" => {
                if environment.is_some() {
                    return Err("флаг --environment указан повторно".to_owned());
                }
                let value = args.next().ok_or_else(|| {
                    "после --environment требуется procedural или путь .hdr".to_owned()
                })?;
                environment = Some(if value == "procedural" {
                    EnvironmentMode::Procedural
                } else {
                    let path = VirtualPath::parse(&value)
                        .map_err(|error| format!("некорректный путь --environment: {error}"))?;
                    let is_hdr = path
                        .as_str()
                        .rsplit('/')
                        .next()
                        .and_then(|name| name.rsplit_once('.'))
                        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("hdr"));
                    if !is_hdr {
                        return Err(
                            "--environment должен указывать на procedural или .hdr".to_owned()
                        );
                    }
                    EnvironmentMode::Hdr(path.as_str().to_owned())
                });
            }
            "--benchmark-json" => {
                if benchmark_json.is_some() {
                    return Err("флаг --benchmark-json указан повторно".to_owned());
                }
                benchmark_json =
                    Some(args.next().ok_or_else(|| {
                        "после --benchmark-json требуется путь к файлу".to_owned()
                    })?);
            }
            "--warmup-frames" => {
                if warmup_frames.is_some() {
                    return Err("флаг --warmup-frames указан повторно".to_owned());
                }
                let value = args
                    .next()
                    .ok_or_else(|| "после --warmup-frames требуется N".to_owned())?;
                let value = value.parse::<u64>().map_err(|_| {
                    "значение --warmup-frames должно быть неотрицательным целым u64".to_owned()
                })?;
                warmup_frames = Some(value);
            }
            _ => return Err(format!("неизвестный аргумент: {argument}")),
        }
    }
    if scene == Some(Scene::Triangle) && model.is_some() {
        return Err("--scene triangle нельзя сочетать с --model".to_owned());
    }
    if scene != Some(Scene::Terrain)
        && (debug_view.is_some()
            || terrain_tiling.is_some()
            || terrain_variation_projections.is_some()
            || terrain_camera.is_some()
            || terrain_far.is_some())
    {
        return Err(
            "--debug-view, --terrain-tiling, --terrain-variation-projections, --terrain-camera и --terrain-far доступны только с --scene terrain"
                .to_owned(),
        );
    }
    // Камера flyover меняет высоты по сценарию, а дальние данные неизменны.
    if terrain_far.is_some() && terrain_camera.unwrap_or_default() == TerrainCameraMode::Flyover {
        return Err("--terrain-far требует --terrain-camera flat или slope".to_owned());
    }
    if resize_test && frames.is_some_and(|count| count < 120) {
        return Err("с --resize-test значение --frames должно быть не меньше 120".to_owned());
    }
    let benchmark = match (benchmark_json, warmup_frames) {
        (None, Some(_)) => return Err("--warmup-frames требует --benchmark-json".to_owned()),
        (None, None) => None,
        (Some(path), warmup) => {
            let Some(frames) = frames else {
                return Err("--benchmark-json требует --frames".to_owned());
            };
            if resize_test {
                return Err("--benchmark-json нельзя сочетать с --resize-test".to_owned());
            }
            let warmup_frames = warmup.unwrap_or(DEFAULT_WARMUP_FRAMES);
            if warmup_frames >= frames {
                return Err(format!(
                    "--frames ({frames}) должен быть больше --warmup-frames ({warmup_frames}, по умолчанию {DEFAULT_WARMUP_FRAMES})"
                ));
            }
            if frames - warmup_frames > MAX_MEASURED_FRAMES {
                return Err(format!(
                    "--benchmark-json поддерживает не более {MAX_MEASURED_FRAMES} измеряемых кадров"
                ));
            }
            Some(BenchmarkOptions {
                path,
                warmup_frames,
            })
        }
    };
    if capture_path.is_some() && benchmark.is_some() {
        return Err("--capture нельзя сочетать с --benchmark-json".to_owned());
    }
    Ok(Options {
        frames,
        render_scale,
        camera_settings,
        post_process,
        resize_test,
        scene: scene.unwrap_or_default(),
        model,
        texture,
        environment,
        debug_overlay,
        no_bindless,
        debug_view: debug_view.unwrap_or(DebugView::Lit),
        terrain_tiling: terrain_tiling.unwrap_or_default(),
        terrain_variation_projections: terrain_variation_projections.unwrap_or_default(),
        terrain_camera: terrain_camera.unwrap_or_default(),
        terrain_far,
        fog,
        capture_path,
        benchmark,
    })
}

/// Объём тумана вокруг сцены для `--fog`; камера `terrain` летит внутри большого объёма.
fn fog_volume(scene: Scene, quality: FogQuality) -> FogVolume {
    let (size, density, edge_softness, noise_scale) = if scene == Scene::Terrain {
        ([256.0, 40.0, 256.0], 0.02, 8.0, 16.0)
    } else if scene == Scene::Projectors {
        ([14.0, 10.0, 12.0], 0.06, 0.5, 1.5)
    } else {
        ([10.0, 3.0, 10.0], 0.25, 1.0, 1.5)
    };
    FogVolume {
        size,
        density,
        edge_softness,
        noise_scale,
        quality,
        ..FogVolume::default()
    }
}

/// Загружает `.postprocess` из `--post-process`; без флага постобработка берётся из камеры.
fn load_post_process(
    options: &Options,
    resources: &ResourceHandle,
) -> Result<Option<PostProcessSettings>, String> {
    let Some(path) = &options.post_process else {
        return Ok(None);
    };
    let bytes = resources
        .read_all(path)
        .map_err(|error| format!("{path}: {error}"))?
        .wait()
        .map_err(|error| format!("{path}: {error}"))?;
    let source = String::from_utf8(bytes)
        .map_err(|error| format!("{path}: файл должен быть UTF-8: {error}"))?;
    PostProcessSettings::parse(path, &source)
        .map(Some)
        .map_err(|error| error.to_string())
}

fn validate_capture_path(path: &Path) -> Result<(), String> {
    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
    {
        return Err("--capture должен указывать на файл .png".to_owned());
    }
    if path.exists() {
        return Err(format!("файл захвата уже существует: {}", path.display()));
    }
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    match std::fs::metadata(parent) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("{} не является каталогом", parent.display())),
        Err(error) => Err(format!("каталог {} недоступен: {error}", parent.display())),
    }
}

fn write_capture(path: &Path, image: &engine_render::CapturedImage) -> Result<(), String> {
    let file = File::create(path)
        .map_err(|error| format!("cannot create capture {}: {error}", path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("cannot encode capture {}: {error}", path.display()))?;
    writer
        .write_image_data(&image.rgba8)
        .map_err(|error| format!("cannot write capture {}: {error}", path.display()))
}

/// Читает 3D LUT `.cube`, на которую ссылается цветокоррекция постобработки; `None` без LUT.
fn load_color_lut(
    post: &PostProcessSettings,
    resources: &ResourceHandle,
) -> Result<Option<CubeLut>, String> {
    let Some(path) = post.color_grading.lut_path() else {
        return Ok(None);
    };
    let bytes = resources
        .read_all(format!("/{path}"))
        .map_err(|error| format!("/{path}: {error}"))?
        .wait()
        .map_err(|error| format!("/{path}: {error}"))?;
    let source = String::from_utf8(bytes)
        .map_err(|error| format!("/{path}: файл должен быть UTF-8: {error}"))?;
    CubeLut::parse(format!("/{path}"), &source)
        .map(Some)
        .map_err(|error| error.to_string())
}

/// Переводит постобработку в настройки renderer; выключенные exposure и tonemapping дают
/// тождественные значения. Совпадает с маппингом runtime (`render_post_process`).
/// `lut` — LUT, созданная renderer для `color_grading.lut`.
fn render_post_process(post: &PostProcessSettings, lut: Option<ColorLutId>) -> PostProcess {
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
    let tonemapper = if post.tonemapping.enabled {
        match post.tonemapping.tonemapper {
            Tonemapper::Aces => RenderTonemapper::Aces,
            Tonemapper::Neutral => RenderTonemapper::Neutral,
            Tonemapper::None => RenderTonemapper::None,
        }
    } else {
        RenderTonemapper::None
    };
    let (bloom, ao, grading) = (post.bloom, post.ambient_occlusion, &post.color_grading);
    let (vignette, aberration, grain) = (post.vignette, post.chromatic_aberration, post.film_grain);
    let (dof, motion) = (post.depth_of_field, post.motion_blur);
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
            quality: match ao.quality {
                engine_scene::AmbientOcclusionQuality::Low => {
                    engine_render::AmbientOcclusionQuality::Low
                }
                engine_scene::AmbientOcclusionQuality::Medium => {
                    engine_render::AmbientOcclusionQuality::Medium
                }
                engine_scene::AmbientOcclusionQuality::High => {
                    engine_render::AmbientOcclusionQuality::High
                }
            },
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
            enabled: dof.enabled,
            focus_distance: dof.focus_distance,
            aperture: dof.aperture,
            focal_length_mm: dof.focal_length_mm,
            max_blur_px: dof.max_blur_px,
        },
        ssr: engine_scene_render::ssr(post.ssr),
        motion_blur: engine_render::MotionBlur {
            enabled: motion.enabled,
            shutter_angle_deg: motion.shutter_angle_deg,
            samples: motion.samples,
            max_blur_px: motion.max_blur_px,
        },
    }
}

fn load_camera_settings(
    options: &Options,
    resources: &ResourceHandle,
) -> Result<CameraSettings, String> {
    if let Some(path) = &options.camera_settings {
        let bytes = resources
            .read_all(path)
            .map_err(|error| format!("{path}: {error}"))?
            .wait()
            .map_err(|error| format!("{path}: {error}"))?;
        let source = String::from_utf8(bytes)
            .map_err(|error| format!("{path}: файл должен быть UTF-8: {error}"))?;
        CameraSettings::parse(path, &source).map_err(|error| error.to_string())
    } else {
        Ok(CameraSettings::default())
    }
}

/// Загружает модель или демонстрационную сцену и заменяет текстуры, если задан `--texture`.
fn load_content(options: &Options, assets: &Assets) -> Result<Content, AssetError> {
    let mut content = match &options.model {
        Some(path) => Content::from_model(assets.load_model(path)?, options.scene),
        None => Content::from_scene(options.scene),
    };
    if let Some(path) = &options.texture {
        content.override_texture(assets.load_texture(path)?);
    }
    Ok(content)
}

fn load_environment(
    mode: Option<&EnvironmentMode>,
    assets: &Assets,
    content: &Content,
) -> Result<Option<EnvironmentSource>, String> {
    match mode {
        None => Ok(None),
        Some(EnvironmentMode::Hdr(path)) => {
            let image = assets
                .load_hdr(path)
                .map_err(|error| format!("{path}: {error}"))?;
            Ok(Some(EnvironmentSource::Equirect {
                width: image.width,
                height: image.height,
                rgb: image.rgb,
            }))
        }
        Some(EnvironmentMode::Procedural) => {
            let light = content.light(0.0);
            let sun_direction = -Vec3::from_array(light.direction).normalize_or_zero();
            let sun_direction = if sun_direction.length_squared() > 1e-8 {
                sun_direction.to_array()
            } else {
                Vec3::Y.to_array()
            };
            Ok(Some(EnvironmentSource::Procedural(ProceduralSky {
                zenith_color: [0.2, 0.35, 0.65],
                horizon_color: [0.65, 0.7, 0.75],
                ground_color: [0.12, 0.11, 0.1],
                sun_size_deg: 1.0,
                sun_intensity: 1.0,
                sun_direction,
            })))
        }
    }
}

#[derive(Default)]
struct ResizeTest {
    initial_requested: bool,
    initial_resized: bool,
    minimize_deadline: Option<Instant>,
    restore_requested: bool,
    restore_size: bool,
    complete: bool,
}

/// Аддитивный фонтан, дым и обломки-меши из `debris` вдоль отрезка для ручной проверки частиц.
fn create_particle_emitters(
    renderer: &mut Renderer,
    debris: ParticleMeshPart,
) -> Result<Vec<ParticleEmitterFrame>, String> {
    let fountain = ParticleEmitterDesc {
        capacity: 8192,
        blend: ParticleBlend::Additive,
        shape: ParticleShape::Cone {
            angle: 0.35,
            radius: 0.05,
        },
        rate: 900.0,
        lifetime: [1.2, 2.2],
        speed: [2.5, 3.5],
        size: [0.12, 0.2],
        gravity: [0.0, -3.0, 0.0],
        drag: 0.3,
        collision: Some(ParticleCollision {
            restitution: 0.4,
            friction: 0.2,
            thickness: 0.05,
        }),
        ..ParticleEmitterDesc::default()
    };
    let smoke = ParticleEmitterDesc {
        capacity: 2048,
        blend: ParticleBlend::Alpha,
        shape: ParticleShape::Box {
            half_extents: [0.4, 0.1, 0.4],
        },
        rate: 120.0,
        lifetime: [2.0, 3.0],
        speed: [0.3, 0.6],
        size: [0.6, 0.9],
        gravity: [0.0, 0.4, 0.0],
        drag: 0.5,
        soft_distance: 0.5,
        ..ParticleEmitterDesc::default()
    };
    let blocks = ParticleEmitterDesc {
        render_mode: ParticleRenderMode::Mesh,
        capacity: 512,
        shape: ParticleShape::Segment {
            length: 4.0,
            angle: 0.5,
        },
        rate: 0.0,
        bursts: vec![ParticleBurst {
            time: 0.0,
            count: 150,
        }],
        duration: 9.0,
        lifetime: [7.0, 8.0],
        speed: [2.0, 4.5],
        size: [0.08, 0.2],
        angular_velocity: [-8.0, 8.0],
        gravity: [0.0, -9.8, 0.0],
        size_over_life: vec![
            ParticleSizeKey {
                time: 0.85,
                size: 1.0,
            },
            ParticleSizeKey {
                time: 1.0,
                size: 0.0,
            },
        ],
        collision: Some(ParticleCollision {
            restitution: 0.35,
            friction: 0.3,
            thickness: 0.0,
        }),
        ..ParticleEmitterDesc::default()
    };
    [
        (fountain, Vec3::new(0.0, 1.0, 0.0), None),
        (smoke, Vec3::new(-1.6, 0.5, 0.0), None),
        (blocks, Vec3::new(0.0, -0.9, 1.6), Some(debris)),
    ]
    .into_iter()
    .map(|(desc, position, part)| {
        let emitter = renderer
            .create_particle_emitter(desc)
            .map_err(|error| format!("ошибка создания эмиттера частиц: {error}"))?;
        Ok(ParticleEmitterFrame {
            emitter,
            position: engine_scene::WorldPoint::from_meters(position.to_array()),
            transform: Mat4::from_translation(position).to_cols_array_2d(),
            emitting: true,
            mesh: part.map(|part| ParticleMeshFrame {
                parts: vec![part],
                visible: true,
                wetness: None,
                ripple_strength: None,
            }),
        })
    })
    .collect()
}

struct Sandbox {
    renderer: Option<Renderer>,
    content: Content,
    terrain: Option<TerrainShowcase>,
    environment_source: Option<EnvironmentSource>,
    environment: Option<EnvironmentId>,
    camera_settings: CameraSettings,
    /// Постобработка камеры, разрешённая из `--post-process` или устаревшего `[color]`.
    post_process: PostProcessSettings,
    /// LUT цветокоррекции, прочитанная при запуске; загружается в renderer в `init`.
    color_lut_source: Option<CubeLut>,
    color_lut: Option<ColorLutId>,
    /// Картинка сцены `projectors`.
    projector_picture: Option<TextureId>,
    present_mode: Option<BootstrapPresentMode>,
    reflex: Option<BootstrapReflexMode>,
    /// Reflex-handle renderer; `None`, если Reflex выключен или не поддержан.
    latency: Option<LatencyHandle>,
    /// Счётчик кадров песочницы: id маркеров Reflex и `set_latency_frame`.
    latency_frame: u64,
    /// Предыдущий кадр не был показан: следующий кадр не ждёт Reflex, чтобы не блокироваться.
    previous_skipped: bool,
    pipeline_cache_path: Option<PathBuf>,
    pipeline_cache: Vec<u8>,
    meshes: Vec<(MeshId, MaterialId, bool)>,
    size: PhysicalSize<u32>,
    time: Time,
    previous_elapsed: Option<f32>,
    options: Options,
    presented_frames: u64,
    resize_test: ResizeTest,
    debug_overlay: Option<DebugOverlay>,
    particle_emitters: Vec<ParticleEmitterFrame>,
    profile_summary: ProfileSummary,
    /// Замеры `--benchmark-json`; создаются после появления renderer.
    benchmark: Option<BenchmarkRecorder>,
    capture_pending: bool,
    capture_completed: bool,
    capture_wait_frames: u32,
    /// Физика сцены `stress`; `None` для остальных сцен.
    stress: Option<StressPhysics>,
    failure: Option<String>,
}

/// Итог прогона для сравнения замеров: средние CPU-фазы renderer и draw'ы последнего кадра.
#[derive(Debug, Default)]
struct ProfileSummary {
    frames: u32,
    prepare: Duration,
    record: Duration,
    last_draws: DrawStats,
    /// Шаги физики и число бодрствующих тел в конце прогона; `None` без физики.
    physics: Option<(StepStats, usize)>,
}

impl ProfileSummary {
    fn add(&mut self, frame: &FrameProfile) {
        self.frames += 1;
        self.prepare += frame.cpu.prepare;
        self.record += frame.cpu.record;
        self.last_draws = frame.draws;
    }

    /// Строка итога; `None`, если renderer не отдал ни одного профиля.
    fn line(&self) -> Option<String> {
        if self.frames == 0 {
            return None;
        }
        let average_ms = |total: Duration| total.as_secs_f64() * 1000.0 / f64::from(self.frames);
        let draws = self.last_draws;
        let mut line = format!(
            "profile: {} frames, renderer CPU avg prepare {:.3} ms, record {:.3} ms; last frame draws scene {} (culled {}), shadow {} (culled {}), terrain {} calls / {} patches",
            self.frames,
            average_ms(self.prepare),
            average_ms(self.record),
            draws.scene_draw_calls,
            draws.scene_culled,
            draws.shadow_draw_calls,
            draws.shadow_culled,
            draws.terrain_draw_calls,
            draws.terrain_patches,
        );
        if let Some((stats, awake)) = self.physics {
            line.push_str(&format!(
                "; physics step avg {:.3} ms (max {:.3} ms, {} steps), awake {awake}",
                stats.avg_ms(),
                stats.max_ms(),
                stats.steps,
            ));
        }
        Some(line)
    }
}

impl Sandbox {
    fn new(
        options: Options,
        mut content: Content,
        mut camera_settings: CameraSettings,
        environment_source: Option<EnvironmentSource>,
        present_mode: Option<BootstrapPresentMode>,
        pipeline_cache_path: Option<PathBuf>,
        pipeline_cache: Vec<u8>,
    ) -> Self {
        content.terrain_camera = options.terrain_camera;
        if let Some(render_scale) = options.render_scale {
            camera_settings.render.render_scale = render_scale;
        }
        Self {
            renderer: None,
            content,
            terrain: None,
            environment_source,
            environment: None,
            camera_settings,
            post_process: PostProcessSettings::default(),
            color_lut_source: None,
            color_lut: None,
            projector_picture: None,
            present_mode,
            reflex: None,
            latency: None,
            latency_frame: 0,
            previous_skipped: false,
            pipeline_cache_path,
            pipeline_cache,
            meshes: Vec::new(),
            size: PhysicalSize::new(0, 0),
            time: Time::new(),
            previous_elapsed: None,
            options,
            presented_frames: 0,
            resize_test: ResizeTest::default(),
            debug_overlay: None,
            particle_emitters: Vec::new(),
            profile_summary: ProfileSummary::default(),
            benchmark: None,
            capture_pending: false,
            capture_completed: false,
            capture_wait_frames: 0,
            stress: None,
            failure: None,
        }
    }

    fn report_resize(&mut self, width: u32, height: u32) {
        println!("Resized: {width}x{height} (physical pixels)");
        self.size = PhysicalSize::new(width, height);
        if let Some(renderer) = self.renderer.as_mut() {
            renderer.resize(width, height);
        }
        if self.options.resize_test {
            if self.resize_test.initial_requested
                && width == RESIZE_SIZE.width
                && height == RESIZE_SIZE.height
            {
                self.resize_test.initial_resized = true;
            }
            if self.resize_test.restore_requested
                && width == RESTORE_SIZE.width
                && height == RESTORE_SIZE.height
            {
                self.resize_test.restore_size = true;
            }
        }
    }

    fn request_inner_size(&mut self, window: &Window, target: PhysicalSize<u32>) {
        if let Some(actual_size) = window.request_inner_size(target) {
            println!(
                "request_inner_size actual: {}x{} (physical pixels)",
                actual_size.width, actual_size.height
            );
            self.report_resize(actual_size.width, actual_size.height);
            if actual_size != target {
                self.failure = Some(format!(
                    "resize-test: requested {}x{}, actual {}x{}",
                    target.width, target.height, actual_size.width, actual_size.height
                ));
            }
        }
    }

    fn advance_resize_test(&mut self, window: &Window) {
        if !self.options.resize_test || self.failure.is_some() || self.resize_test.complete {
            return;
        }
        if !self.resize_test.initial_requested && self.presented_frames >= 30 {
            self.resize_test.initial_requested = true;
            println!("resize-test: requesting 960x540 after 30 presentations");
            self.request_inner_size(window, RESIZE_SIZE);
        }
        if self.resize_test.initial_resized
            && self.presented_frames >= 60
            && self.resize_test.minimize_deadline.is_none()
        {
            println!("resize-test: minimizing after 60 presentations");
            window.set_minimized(true);
            self.resize_test.minimize_deadline = Some(Instant::now() + Duration::from_millis(250));
        }
        if !self.resize_test.restore_requested
            && self
                .resize_test
                .minimize_deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
        {
            println!("resize-test: restoring after 250ms");
            window.set_minimized(false);
            self.resize_test.restore_requested = true;
            self.request_inner_size(window, RESTORE_SIZE);
        }
        if self.resize_test.restore_requested
            && self.resize_test.restore_size
            && window.is_minimized() != Some(true)
        {
            self.resize_test.complete = true;
            println!("resize-test: restore complete; actual 1280x720");
        }
    }

    fn upload_content(&mut self, renderer: &mut Renderer) -> Result<(), String> {
        let mut texture_cache = HashMap::new();
        for mesh in &self.content.meshes {
            let id = match &mesh.tree {
                Some(tree) => renderer.create_tree_mesh(&mesh.vertices, tree, &mesh.indices),
                None => renderer.create_mesh(&mesh.vertices, &mesh.indices),
            }
            .map_err(|error| format!("ошибка создания меша: {error}"))?;
            let base_color_texture = mesh
                .material
                .base_color_texture
                .map(|index| {
                    upload_content_texture(
                        renderer,
                        &self.content.textures,
                        &mut texture_cache,
                        index,
                        TextureColorSpace::Srgb,
                        TextureRole::Color,
                    )
                })
                .transpose()?;
            let metallic_roughness_texture = mesh
                .material
                .metallic_roughness_texture
                .map(|index| {
                    upload_content_texture(
                        renderer,
                        &self.content.textures,
                        &mut texture_cache,
                        index,
                        TextureColorSpace::Linear,
                        TextureRole::Color,
                    )
                })
                .transpose()?;
            let normal_texture = mesh
                .material
                .normal_texture
                .map(|index| {
                    upload_content_texture(
                        renderer,
                        &self.content.textures,
                        &mut texture_cache,
                        index,
                        TextureColorSpace::Linear,
                        TextureRole::Normal,
                    )
                })
                .transpose()?;
            let emissive_texture = mesh
                .material
                .emissive_texture
                .map(|index| {
                    upload_content_texture(
                        renderer,
                        &self.content.textures,
                        &mut texture_cache,
                        index,
                        TextureColorSpace::Srgb,
                        TextureRole::Color,
                    )
                })
                .transpose()?;
            let occlusion_texture = mesh
                .material
                .occlusion_texture
                .map(|index| {
                    upload_content_texture(
                        renderer,
                        &self.content.textures,
                        &mut texture_cache,
                        index,
                        TextureColorSpace::Linear,
                        TextureRole::Color,
                    )
                })
                .transpose()?;
            let material_id = renderer
                .create_material(&Material {
                    shader: None,
                    user_values: [[0.0; 4]; 16],
                    texture_scales: [1.0; 8],
                    user_textures: [None; 8],
                    base_color: mesh.material.base_color,
                    metallic: mesh.material.metallic,
                    roughness: mesh.material.roughness,
                    emissive: mesh.material.emissive,
                    opacity: mesh.material.opacity,
                    alpha_mode: model_alpha_mode(mesh.material.alpha_mode),
                    double_sided: mesh.material.double_sided,
                    base_color_texture,
                    metallic_roughness_texture,
                    normal_texture,
                    emissive_texture,
                    occlusion_texture,
                    roughness_texture: None,
                    metallic_texture: None,
                    height_texture: None,
                    height_scale: 0.0,
                    wetness: 0.0,
                    ripple_strength: 0.0,
                    normal_scale: mesh.material.normal_scale,
                    occlusion_strength: mesh.material.occlusion_strength,
                    tree: model_tree_surface(&mesh.material),
                })
                .map_err(|error| format!("ошибка создания материала: {error}"))?;
            self.meshes.push((id, material_id, mesh.environment));
        }
        Ok(())
    }

    fn take_failure(&mut self) -> Option<String> {
        self.failure.take()
    }

    fn save_pipeline_cache(&self) {
        let Some(renderer) = self.renderer.as_ref() else {
            return;
        };
        match renderer.pipeline_cache_data() {
            Ok(data) => {
                engine_platform::save_pipeline_cache(self.pipeline_cache_path.as_deref(), &data)
            }
            Err(error) => eprintln!("failed to retrieve pipeline cache: {error}"),
        }
    }
}

impl WindowHandler for Sandbox {
    fn init(&mut self, window: Arc<Window>) -> bool {
        let size = window.inner_size();
        println!("Window: {}x{} (physical pixels)", size.width, size.height);
        self.size = size;
        let config = RendererConfig {
            present_mode: self
                .present_mode
                .map(|mode| match mode {
                    BootstrapPresentMode::Fifo => engine_render::PresentMode::Fifo,
                    BootstrapPresentMode::Mailbox => engine_render::PresentMode::Mailbox,
                    BootstrapPresentMode::Immediate => engine_render::PresentMode::Immediate,
                })
                .unwrap_or_default(),
            low_latency: match self.reflex {
                Some(BootstrapReflexMode::On) => LowLatencyMode::On,
                Some(BootstrapReflexMode::Boost) => LowLatencyMode::Boost,
                Some(BootstrapReflexMode::Off) | None => LowLatencyMode::Off,
            },
            pipeline_cache: self.pipeline_cache.clone(),
            disable_bindless_materials: self.options.no_bindless,
            ..RendererConfig::default()
        };
        match Renderer::new(Arc::clone(&window), size.width, size.height, config) {
            Ok(mut renderer) => {
                self.latency = renderer.latency_handle();
                let capabilities = renderer.capabilities();
                let api_major = (capabilities.api_version >> 22) & 0x7f;
                let api_minor = (capabilities.api_version >> 12) & 0x3ff;
                println!(
                    "GPU: {} (vendor 0x{:04x}), Vulkan {}.{}, discrete: {}, tessellation: {}, transfer queue: {}, bindless materials: {}",
                    capabilities.device_name,
                    capabilities.vendor_id,
                    api_major,
                    api_minor,
                    capabilities.discrete,
                    capabilities.tessellation_shader,
                    capabilities.transfer_queue,
                    capabilities.bindless_materials
                );
                if let Err(error) = self.upload_content(&mut renderer) {
                    self.failure = Some(error);
                    return false;
                }
                if self.content.motion == Scene::Projectors {
                    let picture = projectors::picture();
                    match renderer.create_texture(picture.width, picture.height, &picture.rgba) {
                        Ok(picture) => self.projector_picture = Some(picture),
                        Err(error) => {
                            self.failure = Some(format!("ошибка картинки проектора: {error}"));
                            return false;
                        }
                    }
                }
                if self.content.motion == Scene::Particles {
                    let (mesh, material, _) = self.meshes[0];
                    let debris = ParticleMeshPart {
                        mesh,
                        material: Some(material),
                    };
                    match create_particle_emitters(&mut renderer, debris) {
                        Ok(emitters) => self.particle_emitters = emitters,
                        Err(error) => {
                            self.failure = Some(error);
                            return false;
                        }
                    }
                }
                if let Some(terrain) = self.terrain.as_mut()
                    && let Err(error) = terrain.upload(&mut renderer)
                {
                    self.failure = Some(error);
                    return false;
                }
                if let Some(source) = &self.environment_source {
                    match renderer.create_environment(source) {
                        Ok(environment) => self.environment = Some(environment),
                        Err(error) => {
                            self.failure = Some(format!("ошибка создания environment: {error}"));
                            return false;
                        }
                    }
                }
                if let Some(lut) = &self.color_lut_source {
                    match renderer.create_color_lut(lut.size(), lut.texels()) {
                        Ok(id) => self.color_lut = Some(id),
                        Err(error) => {
                            self.failure = Some(format!("ошибка создания LUT: {error}"));
                            return false;
                        }
                    }
                }
                if self.options.debug_overlay {
                    self.debug_overlay = Some(DebugOverlay::new(
                        &renderer.capabilities().device_name,
                        Instant::now(),
                    ));
                }
                if let Some(benchmark) = self.options.benchmark.as_ref() {
                    self.benchmark = Some(BenchmarkRecorder::new(
                        self.options.frames.unwrap_or(0),
                        benchmark.warmup_frames,
                        renderer.capabilities(),
                        self.reflex,
                    ));
                }
                if self.options.capture_path.is_some() {
                    renderer.request_window_capture();
                    self.capture_pending = true;
                }
                self.renderer = Some(renderer);
                true
            }
            Err(error) => {
                self.failure = Some(format!("ошибка рендерера: {error}"));
                false
            }
        }
    }

    fn frame(&mut self, window: &Window) -> bool {
        let _ = self.time.tick();
        if window.is_minimized() == Some(true) {
            return true;
        }
        // Reflex: сон перед сэмплированием времени; после пропущенного кадра не ждём.
        self.latency_frame = self.latency_frame.saturating_add(1);
        let frame_id = self.latency_frame;
        if let Some(latency) = self.latency.as_ref() {
            if !self.previous_skipped {
                latency.sleep();
            }
            latency.marker(frame_id, LatencyMarker::SimulationStart);
            latency.marker(frame_id, LatencyMarker::InputSample);
            latency.marker(frame_id, LatencyMarker::SimulationEnd);
        }
        let elapsed = self.time.elapsed().as_secs_f32();
        if self.content.terrain_camera == TerrainCameraMode::Flyover
            && let Some(terrain) = self.terrain.as_mut()
            && let Some(renderer) = self.renderer.as_mut()
        {
            match terrain.advance(renderer, elapsed) {
                Ok(Some(cubes)) => self.content.copies = cubes,
                Ok(None) => {}
                Err(error) => {
                    self.failure = Some(error);
                    return false;
                }
            }
        }
        let scene_elapsed = self.content.terrain_camera.scene_time(elapsed);
        let capture_path = self.options.capture_path.clone();
        let Some(renderer) = self.renderer.as_mut() else {
            self.failure = Some("рендерер отсутствует".to_owned());
            return false;
        };
        let models = match self.stress.as_ref() {
            // Копии `stress` берут позы физики; `model` сохраняет подгонку модели (fit).
            Some(stress) => {
                let model = self.content.model(scene_elapsed);
                let (current, previous) = stress.frame_transforms();
                current
                    .iter()
                    .zip(previous)
                    .map(|(current, previous)| {
                        (
                            (*current * model).to_cols_array_2d(),
                            (*previous * model).to_cols_array_2d(),
                        )
                    })
                    .collect::<Vec<_>>()
            }
            None => self
                .content
                .models(scene_elapsed)
                .zip(
                    self.content.models(
                        self.content
                            .terrain_camera
                            .scene_time(self.previous_elapsed.unwrap_or(elapsed)),
                    ),
                )
                .map(|(model, previous)| (model.to_cols_array_2d(), previous.to_cols_array_2d()))
                .collect::<Vec<_>>(),
        };
        let identity = [(
            glam::Mat4::IDENTITY.to_cols_array_2d(),
            glam::Mat4::IDENTITY.to_cols_array_2d(),
        )];
        let draws = self
            .meshes
            .iter()
            .flat_map(|&(mesh, material, environment)| {
                let transforms = if environment {
                    &identity[..]
                } else {
                    &models[..]
                };
                transforms
                    .iter()
                    .map(move |&(model, previous_model)| DrawCommand {
                        position: None,
                        layer: 0,
                        is_static: false,
                        wetness: None,
                        ripple_strength: None,
                        mesh,
                        material: Some(material),
                        model,
                        previous_model: Some(previous_model),
                        mesh_lod: 0,
                        lod_level: 0,
                        casts_shadow: true,
                        skin: None,
                    })
            })
            .collect::<Vec<_>>();
        let gpu_time = renderer.take_gpu_frame_time();
        let overlay = match self.debug_overlay.as_mut() {
            Some(overlay) => overlay.update(Instant::now(), gpu_time),
            None => &[],
        };
        let shadow_cascades = self.content.shadow_cascades(
            scene_elapsed,
            self.size.width,
            self.size.height,
            self.camera_settings,
        );
        let view_projection = self.content.view_projection(
            scene_elapsed,
            self.size.width,
            self.size.height,
            self.camera_settings,
        );
        let camera = self.content.motion.camera_at_with_terrain_mode(
            scene_elapsed,
            self.camera_settings,
            self.content.terrain_camera,
        );
        let (view, projection) = camera
            .map(|camera| {
                (
                    camera.view(),
                    camera.projection(self.size.width, self.size.height),
                )
            })
            .unwrap_or_else(|| {
                if self.content.motion == Scene::Cube {
                    let view = Mat4::from_translation(Vec3::new(0.0, 0.0, -3.0));
                    (view, view_projection * view.inverse())
                } else {
                    (Mat4::IDENTITY, view_projection)
                }
            });
        let (local_lights, local_light_shadows) = match self.projector_picture {
            Some(picture) => projectors::lights(picture),
            None => (
                self.content.local_lights(),
                self.content.local_light_shadows(),
            ),
        };
        let terrain_frames = self
            .terrain
            .as_ref()
            .and_then(TerrainShowcase::frame)
            .into_iter()
            .collect::<Vec<_>>();
        let fog_volumes = self
            .options
            .fog
            .map(|quality| fog_volume(self.content.motion, quality));
        let particle_step = self
            .previous_elapsed
            .map_or(0.0, |previous| (elapsed - previous).max(0.0));
        let frame = Frame {
            origin: engine_scene::ViewOrigin::Absolute,
            scene_time: self.time.elapsed().as_secs_f64(),
            wind: Default::default(),
            joint_palettes: &[],
            clear_color: [
                self.camera_settings.render.clear_color[0],
                self.camera_settings.render.clear_color[1],
                self.camera_settings.render.clear_color[2],
                1.0,
            ],
            camera: FrameCamera {
                view: view.to_cols_array_2d(),
                projection: projection.to_cols_array_2d(),
                position: camera.map_or_else(
                    || self.content.motion.camera_position(scene_elapsed),
                    |camera| camera.position.to_array(),
                ),
            },
            environment: self.environment.map(|id| FrameEnvironment {
                id,
                intensity: 1.0,
                rotation: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
                skybox: true,
            }),
            shadow_cascades: &shadow_cascades,
            light: self.content.light(scene_elapsed),
            lights: &local_lights,
            light_positions: &[],
            local_light_shadows: &local_light_shadows,
            draws: &draws,
            overlay,
            ui: &[],
            debug_view: self.options.debug_view,
            view: ViewSettings {
                render_scale: self.camera_settings.render.render_scale,
                post: render_post_process(&self.post_process, self.color_lut),
                screen_shaders: engine_render::ScreenShaders::default(),
                anti_aliasing: match self.camera_settings.render.anti_aliasing {
                    AntiAliasing::Fxaa => RenderAntiAliasing::Fxaa,
                    AntiAliasing::None => RenderAntiAliasing::None,
                    AntiAliasing::Taa => RenderAntiAliasing::Taa,
                    AntiAliasing::Fsr => RenderAntiAliasing::Fsr,
                    AntiAliasing::Dlss => RenderAntiAliasing::Dlss,
                },
            },
            reset_history: false,
            particles: &self.particle_emitters,
            terrains: &terrain_frames,
            fog_volumes: fog_volumes.as_slice(),
            decals: &[],
            reflection_probes: &[],
            probe_draws: None,
            particle_step,
            ribbons: Default::default(),
        };
        renderer.set_latency_frame(frame_id);
        let status = renderer.render_frame(&frame);
        if self.capture_pending {
            for (_, result) in renderer.take_captures() {
                self.capture_pending = false;
                match result {
                    Ok(image) => match write_capture(
                        capture_path
                            .as_deref()
                            .expect("capture path exists for a queued request"),
                        &image,
                    ) {
                        Ok(()) => {
                            self.capture_completed = true;
                            println!(
                                "capture: {} ({}x{})",
                                capture_path.as_ref().unwrap().display(),
                                image.width,
                                image.height
                            );
                        }
                        Err(error) => {
                            self.failure = Some(error);
                            return false;
                        }
                    },
                    Err(error) => {
                        self.failure = Some(format!("window capture failed: {error}"));
                        return false;
                    }
                }
            }
        }
        // Профиль относится к только что отправленному вызову: берём его после render_frame.
        let frame_profile = renderer.take_frame_profile();
        if let Some(profile) = &frame_profile {
            self.profile_summary.add(profile);
            if let Some(overlay) = self.debug_overlay.as_mut() {
                overlay.record_frame_profile(profile);
            }
        }
        if let Some(benchmark) = self.benchmark.as_mut() {
            benchmark.observe(Observation {
                presented: matches!(status, Ok(FrameStatus::Presented)),
                now: Instant::now(),
                size: (self.size.width, self.size.height),
                present_mode: renderer.present_mode(),
                profile: frame_profile,
            });
        }
        // Физика шагает после каждой презентации, включая последнюю, и ждёт следующей.
        if physics_advances(&status)
            && let Some(stress) = self.stress.as_mut()
        {
            match stress.advance_after_presentation() {
                Ok(step) => {
                    if stress.take_truncation_warning() {
                        eprintln!(
                            "предупреждение: broadphase физики остановился на пределе сравнений; новые контакты появляются с задержкой"
                        );
                    }
                    if let Some(benchmark) = self.benchmark.as_mut() {
                        benchmark.observe_physics_step(step);
                    }
                }
                Err(error) => {
                    self.failure = Some(format!("ошибка физики: {error}"));
                    return false;
                }
            }
        }
        match status {
            Ok(FrameStatus::Presented) => {
                self.previous_skipped = false;
                self.previous_elapsed = Some(elapsed);
                self.presented_frames += 1;
                if let Some(overlay) = self.debug_overlay.as_mut() {
                    overlay.frame_presented();
                }
                self.advance_resize_test(window);
                if self
                    .options
                    .frames
                    .is_some_and(|limit| self.presented_frames >= limit)
                {
                    if self.options.capture_path.is_some() && !self.capture_completed {
                        self.capture_wait_frames += 1;
                        if self.capture_wait_frames > 120 {
                            self.failure = Some(
                                "window capture did not complete within 120 frames".to_owned(),
                            );
                            return false;
                        }
                        return true;
                    }
                    if self.options.resize_test && !self.resize_test.complete {
                        self.failure = Some(format!(
                            "resize-test не завершился за {} успешных презентаций",
                            self.presented_frames
                        ));
                        return false;
                    }
                    return false;
                }
                true
            }
            Ok(FrameStatus::Skipped) => {
                self.previous_skipped = true;
                true
            }
            Err(error) => {
                self.failure = Some(format!("ошибка Vulkan render_frame: {error}"));
                false
            }
        }
    }

    fn resized(&mut self, width: u32, height: u32) {
        self.report_resize(width, height);
    }

    fn update(&mut self, window: &Window) -> bool {
        self.advance_resize_test(window);
        self.failure.is_none()
    }

    fn exiting(&mut self) {
        if let (Some(terrain), Some(renderer)) = (self.terrain.as_mut(), self.renderer.as_mut())
            && let Err(error) = terrain.destroy(renderer)
        {
            eprintln!("{error}");
        }
        self.renderer.take();
    }
}

fn upload_content_texture(
    renderer: &mut Renderer,
    textures: &[engine_assets::TextureData],
    cache: &mut HashMap<(usize, TextureColorSpace, TextureRole), TextureId>,
    index: usize,
    color_space: TextureColorSpace,
    role: TextureRole,
) -> Result<TextureId, String> {
    if let Some(&texture_id) = cache.get(&(index, color_space, role)) {
        return Ok(texture_id);
    }
    let texture = textures
        .get(index)
        .ok_or_else(|| format!("материал ссылается на отсутствующую текстуру {index}"))?;
    let texture_id = renderer
        .create_texture_with_role(
            texture.width,
            texture.height,
            &texture.rgba,
            color_space,
            role,
        )
        .map_err(|error| format!("ошибка создания текстуры: {error}"))?;
    cache.insert((index, color_space, role), texture_id);
    Ok(texture_id)
}

fn main() -> ExitCode {
    // Ctrl+C в терминале не закрывает движок; выход — закрытием окна или по --frames.
    if let Err(error) = engine_platform::ignore_console_interrupt() {
        eprintln!("Не удалось отключить Ctrl+C: {error}");
    }
    with_executable_directory(std::env::current_exe(), |exe_dir| {
        // SAFETY: called before parsing, resource startup, or any other thread creation.
        unsafe { engine_platform::prepare_vulkan_environment(exe_dir) };
    });
    main_after_vulkan_environment()
}

fn with_executable_directory(
    executable: Result<PathBuf, std::io::Error>,
    prepare: impl FnOnce(&Path),
) {
    let Some(exe_dir) = executable
        .ok()
        .and_then(|path| std::fs::canonicalize(path).ok())
        .and_then(|path| path.parent().map(Path::to_path_buf))
    else {
        return;
    };
    prepare(&exe_dir);
}

fn main_after_vulkan_environment() -> ExitCode {
    let options = match parse_args(env::args().skip(1)) {
        Ok(options) => options,
        Err(error) => {
            eprintln!("Ошибка аргументов: {error}");
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    if let Some(benchmark) = options.benchmark.as_ref()
        && let Err(error) = validate_output_path(Path::new(&benchmark.path))
    {
        eprintln!("Ошибка --benchmark-json: {error}");
        return ExitCode::from(2);
    }
    if let Some(path) = options.capture_path.as_deref()
        && let Err(error) = validate_capture_path(path)
    {
        eprintln!("Ошибка --capture: {error}");
        return ExitCode::from(2);
    }
    let bootstrap = match BootstrapConfig::load("bootstrap.rves") {
        Ok(config) => config,
        Err(error) => {
            eprintln!("Ошибка настроек: {error}");
            return ExitCode::from(2);
        }
    };
    let terrain = if options.scene == Scene::Terrain {
        match TerrainShowcase::new(
            options.terrain_tiling,
            options.terrain_variation_projections,
            options.terrain_far,
        ) {
            Ok(terrain) => Some(terrain),
            Err(error) => {
                eprintln!("Ошибка процедурного terrain: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let present_mode = bootstrap.present_mode;
    let reflex = bootstrap.reflex;
    let default_window = WindowConfig::default();
    let config = WindowConfig {
        title: bootstrap.window_title.unwrap_or(default_window.title),
        width: bootstrap.window_size_x.unwrap_or(default_window.width),
        height: bootstrap.window_size_y.unwrap_or(default_window.height),
        ..WindowConfig::default()
    };
    let mut resources = match ResourceSystem::start(ResourceConfig {
        root: ASSETS_DIR.into(),
        ..ResourceConfig::default()
    }) {
        Ok(resources) => resources,
        Err(error) => {
            eprintln!("Ошибка ресурса: {error}");
            return ExitCode::from(2);
        }
    };
    let assets = Assets::with_resources(resources.handle());
    let content = match load_content(&options, &assets) {
        Ok(content) => content,
        Err(error) => {
            eprintln!("Ошибка ресурса: {error}");
            return ExitCode::from(2);
        }
    };
    let camera_settings = match load_camera_settings(&options, &resources.handle()) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("Ошибка настроек камеры: {error}");
            return ExitCode::from(2);
        }
    };
    let environment_source = match load_environment(options.environment.as_ref(), &assets, &content)
    {
        Ok(environment) => environment,
        Err(error) => {
            eprintln!("Ошибка environment: {error}");
            return ExitCode::from(2);
        }
    };
    let pipeline_cache_path = engine_platform::pipeline_cache_path(None, "sandbox");
    let pipeline_cache = engine_platform::load_pipeline_cache(pipeline_cache_path.as_deref());
    let post_file = match load_post_process(&options, &resources.handle()) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("Ошибка постобработки: {error}");
            return ExitCode::from(2);
        }
    };
    let post_process = resolve_post_process(&camera_settings, post_file.as_ref());
    let color_lut_source = match load_color_lut(&post_process, &resources.handle()) {
        Ok(lut) => lut,
        Err(error) => {
            eprintln!("Ошибка LUT: {error}");
            return ExitCode::from(2);
        }
    };
    let stress = if content.motion == Scene::Stress {
        match StressPhysics::new(&content.copies) {
            Ok(physics) => Some(physics),
            Err(error) => {
                eprintln!("Ошибка физики: {error}");
                return ExitCode::from(1);
            }
        }
    } else {
        None
    };
    let mut app = Sandbox::new(
        options,
        content,
        camera_settings,
        environment_source,
        present_mode,
        pipeline_cache_path,
        pipeline_cache,
    );
    app.terrain = terrain;
    app.post_process = post_process;
    app.color_lut_source = color_lut_source;
    app.reflex = reflex;
    app.stress = stress;
    let run_result = run(config, &mut app);
    let failure = app.take_failure();
    let mut exit_code = match (run_result, failure) {
        (Err(error), _) => {
            eprintln!("ошибка окна: {error}");
            1
        }
        (Ok(()), Some(error)) => {
            eprintln!("{error}");
            1
        }
        (Ok(()), None) => 0,
    };
    app.profile_summary.physics = app
        .stress
        .as_ref()
        .map(|stress| (stress.stats(), stress.awake()));
    if let Some(line) = app.profile_summary.line() {
        println!("{line}");
    }
    let benchmark = app.options.benchmark.clone().map(|options| {
        let settings = RunSettings {
            scene: app.options.scene,
            model: app.options.model.clone(),
            texture: app.options.texture.clone(),
            environment: app.options.environment.as_ref().map(|mode| match mode {
                EnvironmentMode::Procedural => "procedural".to_owned(),
                EnvironmentMode::Hdr(path) => path.clone(),
            }),
            camera_settings: app.options.camera_settings.clone(),
            post_process: app.options.post_process.clone(),
            render_scale: app.camera_settings.render.render_scale,
            debug_overlay: app.options.debug_overlay,
        };
        (PathBuf::from(options.path), app.benchmark.take(), settings)
    });
    app.save_pipeline_cache();
    drop(app);
    if let Err(error) = resources.shutdown() {
        eprintln!("Ошибка завершения ресурсного сервиса: {error}");
        if exit_code == 0 {
            exit_code = 1;
        }
    }
    if let Some((path, recorder, settings)) = benchmark.filter(|_| exit_code == 0) {
        let result = match recorder {
            Some(recorder) => benchmark::finish_and_write(recorder, settings, &path),
            None => Err("бенчмарк прерван: измерения не начались".to_owned()),
        };
        if let Err(error) = result {
            eprintln!("{error}");
            exit_code = 1;
        }
    }
    ExitCode::from(exit_code)
}

/// Мир `stress` шагает только после презентации кадра: пропущенный кадр и сбой рендера шага не делают.
fn physics_advances<E>(status: &Result<FrameStatus, E>) -> bool {
    matches!(status, Ok(FrameStatus::Presented))
}

#[cfg(test)]
mod tests {
    use super::{
        CameraSettings, Content, DebugView, EnvironmentMode, FogQuality, Options, ProfileSummary,
        RESIZE_SIZE, RESTORE_SIZE, Sandbox, Scene, StepStats, TerrainCameraMode, TerrainFarMode,
        TerrainTiling, TerrainVariationProjections, parse_args, physics_advances,
        validate_capture_path, with_executable_directory,
    };
    use engine_assets::Assets;
    use engine_render::{DrawStats, FrameProfile, FrameStatus};
    use engine_resources::{ResourceConfig, ResourceSystem};
    use std::path::Path;
    use std::time::Duration;

    fn sandbox(options: Options) -> Sandbox {
        let content = Content::from_scene(options.scene);
        Sandbox::new(
            options,
            content,
            CameraSettings::default(),
            None,
            None,
            None,
            Vec::new(),
        )
    }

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

        let mapped = super::render_post_process(&post, None);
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

    #[test]
    fn profile_summary_averages_cpu_phases_and_keeps_last_frame_draws() {
        let mut summary = ProfileSummary::default();
        assert_eq!(summary.line(), None);
        for (record_ms, scene_draw_calls) in [(2, 10), (4, 12)] {
            let mut frame = FrameProfile {
                draws: DrawStats {
                    scene_draw_calls,
                    scene_culled: 3,
                    shadow_draw_calls: 7,
                    shadow_culled: 1,
                    terrain_draw_calls: 0,
                    terrain_patches: 0,
                    foliage_candidates: 0,
                    foliage_dropped: 0,
                    foliage_instances: 0,
                    foliage_draw_calls: 0,
                },
                ..FrameProfile::default()
            };
            frame.cpu.record = Duration::from_millis(record_ms);
            summary.add(&frame);
        }

        assert_eq!(
            summary.line().as_deref(),
            Some(
                "profile: 2 frames, renderer CPU avg prepare 0.000 ms, record 3.000 ms; last frame draws scene 12 (culled 3), shadow 7 (culled 1), terrain 0 calls / 0 patches"
            )
        );
    }

    #[test]
    fn profile_line_appends_physics_step_time_and_awake_count_only_when_present() {
        let mut summary = ProfileSummary {
            frames: 1,
            ..ProfileSummary::default()
        };
        let without = summary.line();
        summary.physics = Some((
            StepStats {
                steps: 2,
                total: Duration::from_millis(6),
                max: Duration::from_millis(4),
            },
            5,
        ));
        let with = summary.line().expect("профиль есть");
        assert!(with.starts_with(without.as_deref().expect("профиль есть")));
        assert!(with.ends_with("; physics step avg 3.000 ms (max 4.000 ms, 2 steps), awake 5"));
    }

    #[test]
    fn missing_current_exe_skips_vulkan_environment_preparation() {
        let mut prepared = false;
        with_executable_directory(Err(std::io::Error::other("current_exe failed")), |_| {
            prepared = true
        });
        assert!(!prepared);
    }

    #[test]
    fn procedural_content_loads_when_the_assets_root_is_missing() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rve-sandbox-missing-assets-{}-{nonce}",
            std::process::id()
        ));
        let mut resources = ResourceSystem::start(ResourceConfig {
            root,
            ..ResourceConfig::default()
        })
        .unwrap();
        let assets = Assets::with_resources(resources.handle());
        let options = parse_args(["--scene", "triangle"]).unwrap();
        let content = super::load_content(&options, &assets).unwrap();
        assert!(!content.meshes.is_empty());
        resources.shutdown().unwrap();
    }

    #[test]
    fn color_lut_is_read_from_the_postprocess_reference_and_errors_name_the_file() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("rve-sandbox-lut-{}-{nonce}", std::process::id()));
        std::fs::create_dir_all(root.join("luts")).unwrap();
        let identity = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        std::fs::write(root.join("luts/id.cube"), identity).unwrap();
        std::fs::write(root.join("luts/bad.cube"), "LUT_1D_SIZE 2\n").unwrap();
        let mut resources = ResourceSystem::start(ResourceConfig {
            root: root.clone(),
            ..ResourceConfig::default()
        })
        .unwrap();
        let handle = resources.handle();
        let mut post = engine_scene::PostProcessSettings::default();
        assert_eq!(super::load_color_lut(&post, &handle).unwrap(), None);
        post.color_grading.lut = Some("/luts/id.cube".to_owned());
        let lut = super::load_color_lut(&post, &handle).unwrap().unwrap();
        assert_eq!(lut.size(), 2);
        post.color_grading.lut = Some("/luts/bad.cube".to_owned());
        let error = super::load_color_lut(&post, &handle).unwrap_err();
        assert!(error.contains("/luts/bad.cube"), "{error}");
        post.color_grading.lut = Some("/luts/missing.cube".to_owned());
        assert!(super::load_color_lut(&post, &handle).is_err());
        resources.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn frame_limit_accepts_u64_boundaries() {
        for limit in [1, u64::MAX] {
            let options = parse_args(["--frames".to_owned(), limit.to_string()]).unwrap();
            assert_eq!(options.frames, Some(limit));
        }
    }

    #[test]
    fn scale_accepts_small_positive_values_and_native_resolution() {
        for scale in [f32::MIN_POSITIVE, 1.0] {
            let options = parse_args(["--render-scale".to_owned(), scale.to_string()]).unwrap();
            assert_eq!(options.render_scale, Some(scale));
        }
    }

    #[test]
    fn explicit_render_scale_overrides_the_camera_asset_scale() {
        let options = parse_args(["--render-scale", "0.4"]).unwrap();
        let mut settings = CameraSettings::default();
        settings.render.render_scale = 0.75;
        let sandbox = Sandbox::new(
            options,
            Content::from_scene(Scene::Cube),
            settings,
            None,
            None,
            None,
            Vec::new(),
        );
        assert_eq!(sandbox.camera_settings.render.render_scale, 0.4);
    }

    #[test]
    fn resize_test_accepts_unbounded_run_and_flags_in_any_order() {
        let options = parse_args(["--resize-test"]).unwrap();
        assert!(options.resize_test);
        assert_eq!(options.frames, None);

        let options =
            parse_args(["--resize-test", "--render-scale", "1", "--frames", "120"]).unwrap();
        assert!(options.resize_test);
        assert_eq!(options.frames, Some(120));
        assert_eq!(options.render_scale, Some(1.0));
    }

    #[test]
    fn no_bindless_flag_is_off_by_default_and_rejects_repetition() {
        assert!(!parse_args(["--scene", "stress"]).unwrap().no_bindless);
        assert!(parse_args(["--no-bindless"]).unwrap().no_bindless);
        assert!(parse_args(["--no-bindless", "--no-bindless"]).is_err());
    }

    #[test]
    fn rejects_negative_overflowing_and_malformed_values() {
        for arguments in [
            vec!["--frames", "-1"],
            vec!["--frames", "18446744073709551616"],
            vec!["--frames", "1.5"],
            vec!["--frames", "--resize-test"],
            vec!["--render-scale", "abc"],
            vec!["--render-scale", "-0.5"],
            vec!["--render-scale", "-inf"],
            vec!["--render-scale", "--frames", "120"],
            vec!["--resize-test", "--frames", "119"],
            vec!["120"],
        ] {
            assert!(parse_args(arguments.clone()).is_err(), "{arguments:?}");
        }
    }

    #[test]
    fn capture_path_requires_a_new_png_in_an_existing_directory() {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "rve-sandbox-capture-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let image = root.join("terrain.png");
        assert!(validate_capture_path(&image).is_ok());
        assert!(validate_capture_path(&root.join("terrain.jpg")).is_err());
        assert!(validate_capture_path(&root.join("missing/terrain.png")).is_err());
        std::fs::write(&image, []).unwrap();
        assert!(validate_capture_path(&image).is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resize_progress_requires_requested_and_matching_physical_sizes() {
        let mut sandbox = sandbox(Options {
            frames: None,
            render_scale: Some(1.0),
            camera_settings: None,
            post_process: None,
            resize_test: true,
            scene: Scene::Cube,
            model: None,
            texture: None,
            environment: None,
            debug_overlay: false,
            no_bindless: false,
            debug_view: DebugView::Lit,
            terrain_tiling: TerrainTiling::default(),
            terrain_variation_projections: TerrainVariationProjections::default(),
            terrain_camera: TerrainCameraMode::default(),
            terrain_far: None,
            fog: None,
            capture_path: None,
            benchmark: None,
        });
        sandbox.report_resize(RESIZE_SIZE.width, RESIZE_SIZE.height);
        sandbox.report_resize(RESTORE_SIZE.width, RESTORE_SIZE.height);
        assert!(!sandbox.resize_test.initial_resized);
        assert!(!sandbox.resize_test.restore_size);

        sandbox.resize_test.initial_requested = true;
        sandbox.resize_test.restore_requested = true;
        sandbox.report_resize(0, 0);
        sandbox.report_resize(RESIZE_SIZE.width, RESIZE_SIZE.height + 1);
        sandbox.report_resize(RESTORE_SIZE.width + 1, RESTORE_SIZE.height);
        assert!(!sandbox.resize_test.initial_resized);
        assert!(!sandbox.resize_test.restore_size);

        sandbox.report_resize(RESIZE_SIZE.width, RESIZE_SIZE.height);
        assert!(sandbox.resize_test.initial_resized);
        assert!(!sandbox.resize_test.restore_size);
        sandbox.report_resize(RESTORE_SIZE.width, RESTORE_SIZE.height);
        assert!(sandbox.resize_test.restore_size);
        assert!(!sandbox.resize_test.complete);
    }

    #[test]
    fn normal_resize_does_not_advance_disabled_resize_test() {
        let mut sandbox = sandbox(parse_args(Vec::<String>::new()).unwrap());
        sandbox.resize_test.initial_requested = true;
        sandbox.resize_test.restore_requested = true;

        sandbox.report_resize(RESIZE_SIZE.width, RESIZE_SIZE.height);
        sandbox.report_resize(RESTORE_SIZE.width, RESTORE_SIZE.height);
        assert!(!sandbox.resize_test.initial_resized);
        assert!(!sandbox.resize_test.restore_size);
    }

    #[test]
    fn physics_steps_only_after_a_presented_frame() {
        assert!(physics_advances::<()>(&Ok(FrameStatus::Presented)));
        assert!(!physics_advances::<()>(&Ok(FrameStatus::Skipped)));
        assert!(!physics_advances::<()>(&Err(())));
    }

    #[test]
    fn failure_can_be_taken_only_once_after_the_event_loop() {
        let mut sandbox = sandbox(parse_args(Vec::<String>::new()).unwrap());
        assert_eq!(sandbox.take_failure(), None);
        sandbox.failure = Some("render failed".to_owned());
        assert_eq!(sandbox.take_failure().as_deref(), Some("render failed"));
        assert_eq!(sandbox.take_failure(), None);
    }

    #[test]
    fn parses_all_supported_flags() {
        let options = parse_args([
            "--frames",
            "120",
            "--render-scale",
            "0.5",
            "--camera-settings",
            "/camera/default.camerasettings",
            "--post-process",
            "/post/bloom.postprocess",
            "--resize-test",
            "--scene",
            "triangle",
            "--texture",
            "/texture/paint.png",
            "--debug-overlay",
        ])
        .expect("valid arguments should parse");
        assert_eq!(
            options.post_process.as_deref(),
            Some("post/bloom.postprocess")
        );
        assert_eq!(options.frames, Some(120));
        assert_eq!(options.render_scale, Some(0.5));
        assert_eq!(
            options.camera_settings.as_deref(),
            Some("camera/default.camerasettings")
        );
        assert!(options.resize_test);
        assert_eq!(options.scene, Scene::Triangle);
        assert_eq!(options.model, None);
        assert_eq!(options.texture.as_deref(), Some("/texture/paint.png"));
        assert!(options.debug_overlay);

        let terrain = parse_args([
            "--scene",
            "terrain",
            "--debug-view",
            "lod",
            "--terrain-tiling",
            "plain",
            "--terrain-variation-projections",
            "top",
            "--terrain-camera",
            "slope",
            "--terrain-far",
            "mixed",
            "--fog",
            "high",
            "--capture",
            "terrain.png",
        ])
        .expect("terrain flags should parse");
        assert_eq!(terrain.scene, Scene::Terrain);
        assert_eq!(terrain.debug_view, DebugView::LodLevels);
        assert_eq!(terrain.terrain_tiling, TerrainTiling::Plain);
        assert_eq!(
            terrain.terrain_variation_projections,
            TerrainVariationProjections::TopOnly
        );
        assert_eq!(terrain.terrain_camera, TerrainCameraMode::Slope);
        assert_eq!(terrain.terrain_far, Some(TerrainFarMode::Mixed));
        assert_eq!(terrain.fog, Some(FogQuality::High));
        assert_eq!(
            terrain.capture_path.as_deref(),
            Some(Path::new("terrain.png"))
        );

        let procedural = parse_args(["--environment", "procedural"]).unwrap();
        assert_eq!(procedural.environment, Some(EnvironmentMode::Procedural));
        let hdr = parse_args(["--environment", "/environment/sky.hdr"]).unwrap();
        assert_eq!(
            hdr.environment,
            Some(EnvironmentMode::Hdr("environment/sky.hdr".to_owned()))
        );

        let options = parse_args(["--model", "/model/cube.fbx"]).unwrap();
        assert_eq!(options.model.as_deref(), Some("/model/cube.fbx"));
        assert_eq!(options.texture, None);
        for scene in [
            "shadows",
            "cube",
            "materials",
            "clustered",
            "stress",
            "terrain",
        ] {
            let options = parse_args(["--scene", scene, "--model", "/model/cube.fbx"])
                .expect("non-triangle scenes may load a model");
            assert_eq!(options.scene, Scene::parse(scene).unwrap());
            assert_eq!(options.model.as_deref(), Some("/model/cube.fbx"));
        }
        assert!(parse_args(["--scene", "triangle", "--model", "/model/cube.fbx"]).is_err());
        assert_eq!(
            parse_args(Vec::<String>::new()).unwrap().scene,
            Scene::Shadows
        );
    }

    #[test]
    fn rejects_invalid_or_repeated_flags() {
        for arguments in [
            vec!["--unknown"],
            vec!["--fog"],
            vec!["--fog", "off"],
            vec!["--fog", "low", "--fog", "low"],
            vec!["--frames"],
            vec!["--frames", "abc"],
            vec!["--frames", "0"],
            vec!["--frames", "2", "--frames", "3"],
            vec!["--render-scale"],
            vec!["--render-scale", "NaN"],
            vec!["--render-scale", "inf"],
            vec!["--render-scale", "0"],
            vec!["--render-scale", "2"],
            vec!["--render-scale", "0.5", "--render-scale", "0.25"],
            vec!["--camera-settings"],
            vec!["--post-process"],
            vec!["--post-process", "/camera/default.camerasettings"],
            vec![
                "--post-process",
                "/a.postprocess",
                "--post-process",
                "/b.postprocess",
            ],
            vec!["--camera-settings", "../camera.camerasettings"],
            vec!["--camera-settings", "/camera/default.toml"],
            vec![
                "--camera-settings",
                "/a.camerasettings",
                "--camera-settings",
                "/b.camerasettings",
            ],
            vec!["--resize-test", "--resize-test"],
            vec!["--frames", "119", "--resize-test"],
            vec!["--scene"],
            vec!["--scene", "sphere"],
            vec!["--scene", "cube", "--scene", "triangle"],
            vec!["--model"],
            vec!["--model", "/a.fbx", "--model", "/b.fbx"],
            vec!["--texture"],
            vec!["--texture", "/a.png", "--texture", "/b.png"],
            vec!["--environment"],
            vec!["--environment", "/environment/sky.png"],
            vec!["--environment", "procedural", "--environment", "procedural"],
            vec!["--debug-view"],
            vec!["--debug-view", "pixels"],
            vec!["--debug-view", "lit", "--debug-view", "lod"],
            vec!["--debug-view", "lit"],
            vec!["--scene", "terrain", "--terrain-tiling"],
            vec!["--scene", "terrain", "--terrain-tiling", "noise"],
            vec!["--scene", "terrain", "--terrain-variation-projections"],
            vec![
                "--scene",
                "terrain",
                "--terrain-variation-projections",
                "side",
            ],
            vec![
                "--scene",
                "terrain",
                "--terrain-variation-projections",
                "all",
                "--terrain-variation-projections",
                "top",
            ],
            vec!["--scene", "cube", "--terrain-variation-projections", "top"],
            vec![
                "--scene",
                "terrain",
                "--terrain-tiling",
                "plain",
                "--terrain-tiling",
                "voronoi",
            ],
            vec!["--scene", "terrain", "--terrain-far", "all"],
            vec!["--scene", "cube", "--terrain-far", "all"],
            vec![
                "--scene",
                "terrain",
                "--terrain-camera",
                "flat",
                "--terrain-far",
            ],
            vec![
                "--scene",
                "terrain",
                "--terrain-camera",
                "flat",
                "--terrain-far",
                "near",
            ],
            vec!["--scene", "terrain", "--terrain-camera"],
            vec!["--scene", "terrain", "--terrain-camera", "orbit"],
            vec![
                "--scene",
                "terrain",
                "--terrain-camera",
                "flat",
                "--terrain-camera",
                "slope",
            ],
            vec!["--scene", "cube", "--terrain-camera", "flat"],
            vec!["--scene", "shadows", "--terrain-tiling", "plain"],
            vec!["--capture"],
            vec!["--capture", "a.png", "--capture", "b.png"],
            vec![
                "--scene",
                "terrain",
                "--frames",
                "300",
                "--benchmark-json",
                "bench.json",
                "--capture",
                "capture.png",
            ],
            vec!["--debug-overlay", "--debug-overlay"],
            vec!["--debug-overlay", "1"],
            vec!["--model", "/model/cube.fbx", "--scene", "triangle"],
        ] {
            assert!(parse_args(arguments).is_err());
        }
    }

    #[test]
    fn defaults_to_unbounded_run_at_native_scale() {
        let options = parse_args(Vec::<String>::new()).expect("empty args are valid");
        assert_eq!(options.frames, None);
        assert_eq!(options.render_scale, None);
        assert_eq!(options.camera_settings, None);
        assert!(!options.resize_test);
        assert_eq!(options.scene, Scene::Shadows);
        assert_eq!(options.model, None);
        assert_eq!(options.texture, None);
        assert_eq!(options.debug_view, DebugView::Lit);
        assert_eq!(options.terrain_tiling, TerrainTiling::Voronoi);
        assert_eq!(
            options.terrain_variation_projections,
            TerrainVariationProjections::All
        );
        assert_eq!(options.terrain_camera, TerrainCameraMode::Flyover);
        assert_eq!(options.capture_path, None);
        assert!(!options.debug_overlay);
        assert_eq!(options.benchmark, None);
    }

    #[test]
    fn benchmark_json_uses_default_warmup_and_accepts_zero_warmup() {
        let options = parse_args(["--frames", "300", "--benchmark-json", "bench.json"])
            .expect("valid benchmark arguments");
        let benchmark = options.benchmark.expect("benchmark enabled");
        assert_eq!(benchmark.path, "bench.json");
        assert_eq!(benchmark.warmup_frames, 60);

        let options = parse_args([
            "--frames",
            "10",
            "--benchmark-json",
            "bench.json",
            "--warmup-frames",
            "0",
        ])
        .expect("zero warmup is valid");
        assert_eq!(options.benchmark.expect("enabled").warmup_frames, 0);
    }

    #[test]
    fn benchmark_json_accepts_the_measured_frame_limit_exactly() {
        let options = parse_args(["--frames", "100060", "--benchmark-json", "bench.json"])
            .expect("100000 measured frames after default warmup are valid");
        assert_eq!(options.frames, Some(100_060));
    }

    #[test]
    fn rejects_invalid_benchmark_combinations_with_clear_errors() {
        let cases: [(&[&str], &str); 9] = [
            (&["--benchmark-json", "b.json"], "требует --frames"),
            (
                &["--frames", "300", "--warmup-frames", "5"],
                "требует --benchmark-json",
            ),
            (
                &["--frames", "60", "--benchmark-json", "b.json"],
                "по умолчанию 60",
            ),
            (
                &[
                    "--frames",
                    "10",
                    "--benchmark-json",
                    "b.json",
                    "--warmup-frames",
                    "10",
                ],
                "--frames (10)",
            ),
            (
                &[
                    "--frames",
                    "120",
                    "--benchmark-json",
                    "b.json",
                    "--resize-test",
                ],
                "--resize-test",
            ),
            (
                &["--frames", "100061", "--benchmark-json", "b.json"],
                "не более 100000",
            ),
            (
                &["--frames", "300", "--benchmark-json"],
                "после --benchmark-json требуется путь",
            ),
            (
                &[
                    "--frames",
                    "300",
                    "--benchmark-json",
                    "b.json",
                    "--warmup-frames",
                    "x",
                ],
                "--warmup-frames должно быть",
            ),
            (
                &[
                    "--frames",
                    "300",
                    "--benchmark-json",
                    "a.json",
                    "--benchmark-json",
                    "b.json",
                ],
                "указан повторно",
            ),
        ];
        for (arguments, expected) in cases {
            let error = parse_args(arguments.iter().copied())
                .err()
                .expect("invalid combination");
            assert!(error.contains(expected), "{arguments:?}: {error}");
        }
    }
}
