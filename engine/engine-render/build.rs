//! Компилирует GLSL-шейдеры renderer в SPIR-V через naga.

use naga::back::spv;
use naga::front::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};
use std::env;
use std::fs;
use std::path::PathBuf;

#[path = "src/bindless_shader.rs"]
mod bindless_shader;

const CLUSTER_GRID_X: u32 = 16;
const CLUSTER_GRID_Y: u32 = 9;
const CLUSTER_GRID_Z: u32 = 24;
const MAX_CLUSTER_LIGHTS: usize = 128;
const MAX_RENDERED_LIGHTS: usize = 1024;
const MAX_LOCAL_SHADOW_LAYERS: usize = 32;
const LOCAL_SHADOW_MAP_RESOLUTION: u32 = 1024;
const CLUSTER_COMPUTE_LOCAL_SIZE: u32 = 64;
const SKIN_COMPUTE_LOCAL_SIZE: u32 = 64;
const PARTICLE_COMPUTE_LOCAL_SIZE: u32 = 64;
const MAX_FOG_VOLUMES: usize = 16;

type ShaderBuild = (
    &'static str,
    naga::ShaderStage,
    &'static [(&'static str, &'static str)],
    &'static str,
);

const SHADERS: &[ShaderBuild] = &[
    (
        "foliage_card.vert",
        naga::ShaderStage::Vertex,
        &[],
        "foliage_card.vert.spv",
    ),
    (
        "foliage_card.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1")],
        "foliage_card.shadow.vert.spv",
    ),
    (
        "foliage_card.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1"), ("LOCAL_SHADOW", "1")],
        "foliage_card.shadow.local.vert.spv",
    ),
    (
        "foliage_card.frag",
        naga::ShaderStage::Fragment,
        &[],
        "foliage_card.frag.spv",
    ),
    (
        "foliage_card.frag",
        naga::ShaderStage::Fragment,
        &[("DEPTH_ONLY", "1")],
        "foliage_card.depth.frag.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[],
        "foliage_mesh.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1")],
        "foliage_mesh.shadow.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1"), ("LOCAL_SHADOW", "1")],
        "foliage_mesh.shadow.local.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1")],
        "foliage_mesh.tree.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1"), ("SHADOW", "1")],
        "foliage_mesh.tree.shadow.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1"), ("SHADOW", "1"), ("LOCAL_SHADOW", "1")],
        "foliage_mesh.tree.shadow.local.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("BILLBOARD_CROWN", "1")],
        "foliage_mesh.transition.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("BILLBOARD_CROWN", "1"), ("TREE", "1")],
        "foliage_mesh.transition.tree.vert.spv",
    ),
    (
        "foliage_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1"), ("SHADOW", "1"), ("SHADOW_PART", "1")],
        "foliage_mesh.tree.shadow.part.vert.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[],
        "foliage_mesh.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("DEPTH_ONLY", "1")],
        "foliage_mesh.depth.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TREE", "1")],
        "foliage_mesh.tree.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TREE", "1"), ("DEPTH_ONLY", "1")],
        "foliage_mesh.tree.depth.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("BILLBOARD_TRANSITION", "1")],
        "foliage_mesh.transition.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("BILLBOARD_TRANSITION", "1"), ("DEPTH_ONLY", "1")],
        "foliage_mesh.transition.depth.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[("BILLBOARD_TRANSITION", "1"), ("TREE", "1")],
        "foliage_mesh.transition.tree.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[
            ("BILLBOARD_TRANSITION", "1"),
            ("TREE", "1"),
            ("DEPTH_ONLY", "1"),
        ],
        "foliage_mesh.transition.tree.depth.frag.spv",
    ),
    (
        "foliage_mesh.frag",
        naga::ShaderStage::Fragment,
        &[
            ("BILLBOARD_TRANSITION", "1"),
            ("SHADOW_MASK", "1"),
            ("DEPTH_ONLY", "1"),
        ],
        "foliage_mesh.transition.shadow.frag.spv",
    ),
    (
        "foliage_cull_count.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_cull_count.comp.spv",
    ),
    (
        "foliage_cull_prefix.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_cull_prefix.comp.spv",
    ),
    (
        "foliage_cull_emit.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_cull_emit.comp.spv",
    ),
    (
        "foliage_count.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_count.comp.spv",
    ),
    (
        "foliage_prefix.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_prefix.comp.spv",
    ),
    (
        "foliage_emit.comp",
        naga::ShaderStage::Compute,
        &[],
        "foliage_emit.comp.spv",
    ),
    (
        "equirect_to_cube.comp",
        naga::ShaderStage::Compute,
        &[],
        "equirect_to_cube.comp.spv",
    ),
    ("sky.comp", naga::ShaderStage::Compute, &[], "sky.comp.spv"),
    (
        "irradiance.comp",
        naga::ShaderStage::Compute,
        &[],
        "irradiance.comp.spv",
    ),
    (
        "prefilter.comp",
        naga::ShaderStage::Compute,
        &[],
        "prefilter.comp.spv",
    ),
    (
        "cluster.comp",
        naga::ShaderStage::Compute,
        &[],
        "cluster.comp.spv",
    ),
    (
        "skin.comp",
        naga::ShaderStage::Compute,
        &[],
        "skin.comp.spv",
    ),
    ("mesh.vert", naga::ShaderStage::Vertex, &[], "mesh.vert.spv"),
    (
        "mesh.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1")],
        "mesh.tree.vert.spv",
    ),
    (
        "terrain.vert",
        naga::ShaderStage::Vertex,
        &[],
        "terrain.vert.spv",
    ),
    (
        "terrain.vert",
        naga::ShaderStage::Vertex,
        &[("TERRAIN_SHADOW", "1")],
        "terrain.shadow.vert.spv",
    ),
    (
        "terrain.vert",
        naga::ShaderStage::Vertex,
        &[("TERRAIN_SHADOW", "1"), ("LOCAL_SHADOW", "1")],
        "terrain.shadow.local.vert.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[],
        "mesh.frag.opaque.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TERRAIN", "1")],
        "mesh.frag.terrain.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("NO_SCREEN_AO", "1")],
        "mesh.frag.opaque.no_ao.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("ALPHA_MASK", "1"), ("NO_SCREEN_AO", "1")],
        "mesh.frag.mask.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("ALPHA_BLEND", "1"), ("NO_SCREEN_AO", "1")],
        "mesh.frag.blend.spv",
    ),
    (
        "ribbon.vert",
        naga::ShaderStage::Vertex,
        &[],
        "ribbon.vert.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("RIBBON", "1"), ("ALPHA_BLEND", "1"), ("NO_SCREEN_AO", "1")],
        "mesh.frag.ribbon.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TREE", "1")],
        "mesh.frag.tree.opaque.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TREE", "1"), ("ALPHA_MASK", "1"), ("NO_SCREEN_AO", "1")],
        "mesh.frag.tree.mask.spv",
    ),
    (
        "mesh.frag",
        naga::ShaderStage::Fragment,
        &[("TREE", "1"), ("ALPHA_BLEND", "1"), ("NO_SCREEN_AO", "1")],
        "mesh.frag.tree.blend.spv",
    ),
    (
        "wireframe.frag",
        naga::ShaderStage::Fragment,
        &[],
        "wireframe.frag.spv",
    ),
    (
        "shadow.vert",
        naga::ShaderStage::Vertex,
        &[],
        "shadow.vert.spv",
    ),
    (
        "shadow.vert",
        naga::ShaderStage::Vertex,
        &[("LOCAL_SHADOW", "1")],
        "shadow.local.vert.spv",
    ),
    (
        "shadow.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1")],
        "shadow.tree.vert.spv",
    ),
    (
        "shadow.vert",
        naga::ShaderStage::Vertex,
        &[("TREE", "1"), ("LOCAL_SHADOW", "1")],
        "shadow.tree.local.vert.spv",
    ),
    (
        "shadow.frag",
        naga::ShaderStage::Fragment,
        &[],
        "shadow.frag.spv",
    ),
    (
        "overlay.vert",
        naga::ShaderStage::Vertex,
        &[],
        "overlay.vert.spv",
    ),
    (
        "overlay.frag",
        naga::ShaderStage::Fragment,
        &[],
        "overlay.frag.spv",
    ),
    ("ui.vert", naga::ShaderStage::Vertex, &[], "ui.vert.spv"),
    ("ui.frag", naga::ShaderStage::Fragment, &[], "ui.frag.spv"),
    (
        "fullscreen.vert",
        naga::ShaderStage::Vertex,
        &[],
        "fullscreen.vert.spv",
    ),
    (
        "tonemap.frag",
        naga::ShaderStage::Fragment,
        &[],
        "tonemap.frag.spv",
    ),
    (
        "output.frag",
        naga::ShaderStage::Fragment,
        &[],
        "output.frag.spv",
    ),
    ("taa.frag", naga::ShaderStage::Fragment, &[], "taa.frag.spv"),
    (
        "skybox.vert",
        naga::ShaderStage::Vertex,
        &[],
        "skybox.vert.spv",
    ),
    (
        "skybox.frag",
        naga::ShaderStage::Fragment,
        &[],
        "skybox.frag.spv",
    ),
    (
        "particle_spawn.comp",
        naga::ShaderStage::Compute,
        &[],
        "particle_spawn.comp.spv",
    ),
    (
        "particle_sim.comp",
        naga::ShaderStage::Compute,
        &[],
        "particle_sim.comp.spv",
    ),
    (
        "particle.vert",
        naga::ShaderStage::Vertex,
        &[],
        "particle.vert.spv",
    ),
    (
        "particle.frag",
        naga::ShaderStage::Fragment,
        &[],
        "particle.frag.spv",
    ),
    (
        "particle_mesh.vert",
        naga::ShaderStage::Vertex,
        &[],
        "particle_mesh.vert.spv",
    ),
    (
        "particle_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1")],
        "particle_mesh.shadow.vert.spv",
    ),
    (
        "particle_mesh.vert",
        naga::ShaderStage::Vertex,
        &[("SHADOW", "1"), ("LOCAL_SHADOW", "1")],
        "particle_mesh.shadow.local.vert.spv",
    ),
    (
        "particle_sort.comp",
        naga::ShaderStage::Compute,
        &[],
        "particle_sort.comp.spv",
    ),
    (
        "bloom_prefilter.frag",
        naga::ShaderStage::Fragment,
        &[],
        "bloom_prefilter.frag.spv",
    ),
    (
        "bloom_downsample.frag",
        naga::ShaderStage::Fragment,
        &[],
        "bloom_downsample.frag.spv",
    ),
    (
        "gtao.comp",
        naga::ShaderStage::Compute,
        &[],
        "gtao.comp.spv",
    ),
    (
        "gtao_denoise.comp",
        naga::ShaderStage::Compute,
        &[],
        "gtao_denoise.comp.spv",
    ),
    (
        "ssr_temporal.comp",
        naga::ShaderStage::Compute,
        &[],
        "ssr_temporal.comp.spv",
    ),
    ("ssr.comp", naga::ShaderStage::Compute, &[], "ssr.comp.spv"),
    ("ssr.frag", naga::ShaderStage::Fragment, &[], "ssr.frag.spv"),
    ("hiz.comp", naga::ShaderStage::Compute, &[], "hiz.comp.spv"),
    (
        "occlusion.comp",
        naga::ShaderStage::Compute,
        &[],
        "occlusion.comp.spv",
    ),
    (
        "bloom_upsample.frag",
        naga::ShaderStage::Fragment,
        &[],
        "bloom_upsample.frag.spv",
    ),
    ("fog.frag", naga::ShaderStage::Fragment, &[], "fog.frag.spv"),
    (
        "fog_resolve.frag",
        naga::ShaderStage::Fragment,
        &[("FOG_BLUR", "1")],
        "fog_blur.frag.spv",
    ),
    (
        "fog_resolve.frag",
        naga::ShaderStage::Fragment,
        &[],
        "fog_composite.frag.spv",
    ),
    (
        "motion_blur.frag",
        naga::ShaderStage::Fragment,
        &[],
        "motion_blur.frag.spv",
    ),
    ("dof.frag", naga::ShaderStage::Fragment, &[], "dof.frag.spv"),
    (
        "exposure_histogram.wgsl",
        naga::ShaderStage::Compute,
        &[],
        "exposure_histogram.comp.spv",
    ),
    (
        "exposure_average.comp",
        naga::ShaderStage::Compute,
        &[],
        "exposure_average.comp.spv",
    ),
];

/// Шейдеры, которые читают материал или передают его слот: у них есть второй вариант с define
/// `BINDLESS` и суффиксом `.bindless.spv`.
fn has_bindless_variant(name: &str, defines: &[(&str, &str)]) -> bool {
    match name {
        "mesh.frag" => !defines.contains(&("TERRAIN", "1")),
        "mesh.vert" | "shadow.vert" | "shadow.frag" | "foliage_card.frag" | "foliage_mesh.frag"
        | "particle_mesh.vert" | "ribbon.vert" => true,
        _ => false,
    }
}

/// GLSL `barrier()` lowers to a barrier with subgroup scope, which naga validates only
/// with subgroup capabilities. Renderer shaders need just workgroup synchronisation,
/// so the subgroup bit is removed before validation.
fn drop_subgroup_barriers(block: &mut naga::Block) {
    for statement in block.iter_mut() {
        match statement {
            naga::Statement::ControlBarrier(barrier) | naga::Statement::MemoryBarrier(barrier) => {
                barrier.remove(naga::Barrier::SUB_GROUP);
            }
            naga::Statement::Block(inner) => drop_subgroup_barriers(inner),
            naga::Statement::If { accept, reject, .. } => {
                drop_subgroup_barriers(accept);
                drop_subgroup_barriers(reject);
            }
            naga::Statement::Switch { cases, .. } => {
                for case in cases.iter_mut() {
                    drop_subgroup_barriers(&mut case.body);
                }
            }
            naga::Statement::Loop {
                body, continuing, ..
            } => {
                drop_subgroup_barriers(body);
                drop_subgroup_barriers(continuing);
            }
            _ => {}
        }
    }
}

// Naga 30.0.1 ставит ArrayStride на все массивы, включая Workgroup, где без
// explicit layout это запрещено VUID-StandaloneSpirv-None-10684.
fn fix_workgroup_layout(name: &str, words: &mut Vec<u32>) {
    const OP_TYPE_ARRAY: u32 = 28;
    const OP_TYPE_STRUCT: u32 = 30;
    const OP_TYPE_POINTER: u32 = 32;
    const OP_CONSTANT_NULL: u32 = 46;
    const OP_VARIABLE: u32 = 59;
    const OP_STORE: u32 = 62;
    const OP_DECORATE: u32 = 71;
    const WORKGROUP: u32 = 4;
    const ARRAY_STRIDE: u32 = 6;

    let instructions = || {
        let words = words.as_slice();
        let mut offset = 5;
        std::iter::from_fn(move || {
            let first = *words.get(offset)?;
            let start = offset;
            offset += (first >> 16) as usize;
            Some((start, first & 0xffff, &words[start + 1..offset]))
        })
    };
    let mut remove = Vec::new();
    for (_, op, args) in instructions() {
        let (OP_TYPE_POINTER, &[pointer, WORKGROUP, ty]) = (op, args) else {
            continue;
        };
        if !instructions().any(|(_, op, a)| op == OP_TYPE_ARRAY && a[0] == ty) {
            continue;
        }
        // Проверяем реальные модули при сборке. Нельзя снимать stride у типа
        // буфера или нарушать OpStore нулевого массива, создаваемый Polyfill.
        let mut variable = None;
        let mut zero = None;
        for (start, op, args) in instructions() {
            match (op, args) {
                (OP_TYPE_STRUCT, [_, fields @ ..]) if fields.contains(&ty) => {
                    panic!("{name}: Workgroup array shared with a struct");
                }
                (OP_TYPE_POINTER, [_, space, id]) if *id == ty => {
                    assert_eq!(*space, WORKGROUP, "{name}: shared array pointer");
                }
                (OP_VARIABLE, [id, var, WORKGROUP]) if *id == pointer => variable = Some(*var),
                (OP_CONSTANT_NULL, [id, value]) if *id == ty => zero = Some(*value),
                (OP_DECORATE, [id, ARRAY_STRIDE, _]) if *id == ty => remove.push(start),
                _ => {}
            }
        }
        assert!(
            instructions().any(|(_, op, a)| {
                op == OP_STORE && Some(a[0]) == variable && Some(a[1]) == zero
            }),
            "{name}: missing Workgroup array zero initialization"
        );
    }
    remove.sort_unstable();
    for start in remove.into_iter().rev() {
        words.drain(start..start + 4);
    }
}

fn main() {
    if env::var_os("CARGO_FEATURE_DLSS").is_some() {
        let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
        let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
        if target_os != "windows" || target_arch != "x86_64" || target_env != "msvc" {
            panic!("engine-render feature `dlss` requires the Windows x86_64 MSVC target");
        }
        let sdk_root = env::var_os("RVE_DLSS_SDK").unwrap_or_else(|| {
            panic!("engine-render feature `dlss` requires RVE_DLSS_SDK to point to the NVIDIA DLSS SDK root")
        });
        let sdk_root = PathBuf::from(sdk_root);
        let library_directory = sdk_root.join("lib/Windows_x86_64/x64");
        let library = library_directory.join("nvsdk_ngx_s.lib");
        if !library.is_file() {
            panic!(
                "NVIDIA DLSS SDK library is missing: {}; set RVE_DLSS_SDK to a Windows_x86_64 SDK root containing lib/Windows_x86_64/x64/nvsdk_ngx_s.lib",
                library.display()
            );
        }
        println!(
            "cargo:rustc-link-search=native={}",
            library_directory.display()
        );
        println!("cargo:rustc-link-lib=static=nvsdk_ngx_s");
        println!("cargo:rerun-if-env-changed=RVE_DLSS_SDK");
    }
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo задаёт OUT_DIR"));
    let cluster_count = CLUSTER_GRID_X * CLUSTER_GRID_Y * CLUSTER_GRID_Z;
    fs::write(
        out_dir.join("render_constants.rs"),
        format!(
            "pub const CLUSTER_GRID_X: usize = {CLUSTER_GRID_X};\n\
             pub const CLUSTER_GRID_Y: usize = {CLUSTER_GRID_Y};\n\
             pub const CLUSTER_GRID_Z: usize = {CLUSTER_GRID_Z};\n\
             pub const MAX_CLUSTER_LIGHTS: usize = {MAX_CLUSTER_LIGHTS};\n\
             pub const MAX_RENDERED_LIGHTS: usize = {MAX_RENDERED_LIGHTS};\n\
             /// Maximum point and spot shadow layers shared by a renderer.\n\
             pub const MAX_LOCAL_SHADOW_LAYERS: usize = {MAX_LOCAL_SHADOW_LAYERS};\n\
             /// Resolution of each shared point or spot shadow layer.\n\
             pub const LOCAL_SHADOW_MAP_RESOLUTION: u32 = {LOCAL_SHADOW_MAP_RESOLUTION};\n\
             pub const CLUSTER_COMPUTE_LOCAL_SIZE: u32 = {CLUSTER_COMPUTE_LOCAL_SIZE};\n\
             pub const CLUSTER_COUNT: usize = {cluster_count};\n\
             /// Размер workgroup compute-шейдеров частиц (spawn и sim).\n\
             pub const PARTICLE_COMPUTE_LOCAL_SIZE: u32 = {PARTICLE_COMPUTE_LOCAL_SIZE};\n\
             /// Наибольшее число объёмов тумана, которые рисует один вид.\n\
             pub const MAX_FOG_VOLUMES: usize = {MAX_FOG_VOLUMES};\n"
        ),
    )
    .expect("не удалось записать constants renderer");
    let mut frontend = glsl::Frontend::default();
    let variants = SHADERS.iter().flat_map(|&shader| {
        let bindless = has_bindless_variant(shader.0, shader.2);
        [(shader, false), (shader, true)]
            .into_iter()
            .take(1 + usize::from(bindless))
    });
    let variants = variants.flat_map(|variant| {
        let ((name, _, defines, _), _) = variant;
        let mrt = matches!(
            name,
            "mesh.frag" | "foliage_card.frag" | "foliage_mesh.frag"
        ) && !defines
            .iter()
            .any(|(key, _)| matches!(*key, "DEPTH_ONLY" | "ALPHA_BLEND"));
        [(variant, false), (variant, true)]
            .into_iter()
            .take(1 + usize::from(mrt))
    });
    let variants = variants.flat_map(|variant| {
        let (((_, _, _, output), _), _) = variant;
        let decals = matches!(
            output,
            "mesh.frag.opaque.spv" | "mesh.frag.tree.opaque.spv" | "mesh.frag.terrain.spv"
        );
        [(variant, false), (variant, true)]
            .into_iter()
            .take(1 + usize::from(decals))
    });
    for ((((name, stage, defines, output), bindless), mrt), decals) in variants {
        let path = PathBuf::from("shaders").join(name);
        println!("cargo::rerun-if-changed={}", path.display());
        let source = fs::read_to_string(&path)
            .unwrap_or_else(|error| panic!("не удалось прочитать {}: {error}", path.display()));
        let source = if name.starts_with("foliage_card") || name.starts_with("foliage_mesh") {
            println!("cargo::rerun-if-changed=shaders/foliage_card.glsl");
            println!("cargo::rerun-if-changed=shaders/mesh.frag");
            source
                .replace(
                    "// FOLIAGE_CARD_SHARED",
                    &fs::read_to_string("shaders/foliage_card.glsl").expect("card ABI"),
                )
                .replace(
                    "// FOLIAGE_CARD_LIT",
                    &fs::read_to_string("shaders/mesh.frag")
                        .expect("Lit shader")
                        .replacen("#version 450", "", 1),
                )
        } else if name.starts_with("foliage_") {
            let shared_path = if name.starts_with("foliage_cull_") {
                "shaders/foliage_cull.glsl"
            } else {
                "shaders/foliage_scatter.glsl"
            };
            println!("cargo::rerun-if-changed={shared_path}");
            source.replace(
                if name.starts_with("foliage_cull_") {
                    "// FOLIAGE_CULL_SHARED"
                } else {
                    "// FOLIAGE_SHARED"
                },
                &fs::read_to_string(shared_path).expect("foliage scatter ABI"),
            )
        } else {
            source
        };
        println!("cargo::rerun-if-changed=shaders/tree_wind.glsl");
        let source = source.replace(
            "// TREE_WIND_SHARED",
            &fs::read_to_string("shaders/tree_wind.glsl").expect("tree wind"),
        );
        println!("cargo::rerun-if-changed=shaders/scene_wind.glsl");
        let source = source.replace(
            "// SCENE_WIND_SHARED",
            &fs::read_to_string("shaders/scene_wind.glsl").expect("scene wind"),
        );
        println!("cargo::rerun-if-changed=shaders/bindless_material.glsl");
        let source = source.replace(
            "// BINDLESS_MATERIAL_SHARED",
            &fs::read_to_string("shaders/bindless_material.glsl").expect("bindless material"),
        );
        let mut shader_options = glsl::Options::from(stage);
        if bindless {
            shader_options
                .defines
                .insert("BINDLESS".to_owned(), "1".to_owned());
        }
        if decals {
            shader_options
                .defines
                .insert("rve_decals".into(), "1".into());
        }
        if mrt {
            shader_options
                .defines
                .insert("rve_ssr_mrt".into(), "1".into());
        }
        shader_options.defines.extend(
            defines
                .iter()
                .map(|(name, value)| ((*name).to_owned(), (*value).to_owned())),
        );
        if matches!(
            name,
            "mesh.frag" | "foliage_card.frag" | "foliage_mesh.frag" | "cluster.comp" | "fog.frag"
        ) {
            shader_options.defines.extend([
                ("CLUSTER_GRID_X".to_owned(), CLUSTER_GRID_X.to_string()),
                ("CLUSTER_GRID_Y".to_owned(), CLUSTER_GRID_Y.to_string()),
                ("CLUSTER_GRID_Z".to_owned(), CLUSTER_GRID_Z.to_string()),
                (
                    "MAX_CLUSTER_LIGHTS".to_owned(),
                    MAX_CLUSTER_LIGHTS.to_string(),
                ),
            ]);
        }
        if name == "mesh.frag" || name == "foliage_card.frag" || name == "foliage_mesh.frag" {
            shader_options.defines.extend([
                (
                    "MAX_LOCAL_SHADOW_LAYERS".to_owned(),
                    MAX_LOCAL_SHADOW_LAYERS.to_string(),
                ),
                (
                    "LOCAL_SHADOW_MAP_RESOLUTION".to_owned(),
                    LOCAL_SHADOW_MAP_RESOLUTION.to_string(),
                ),
            ]);
        }
        if (name == "shadow.vert"
            || name == "terrain.vert"
            || name == "foliage_card.vert"
            || name == "foliage_mesh.vert"
            || name == "particle_mesh.vert")
            && shader_options.defines.contains_key("LOCAL_SHADOW")
        {
            shader_options.defines.insert(
                "MAX_LOCAL_SHADOW_LAYERS".to_owned(),
                MAX_LOCAL_SHADOW_LAYERS.to_string(),
            );
        }
        if matches!(name, "fog.frag" | "fog_resolve.frag") {
            shader_options.defines.extend([
                ("MAX_FOG_VOLUMES".to_owned(), MAX_FOG_VOLUMES.to_string()),
                (
                    "MAX_LOCAL_SHADOW_LAYERS".to_owned(),
                    MAX_LOCAL_SHADOW_LAYERS.to_string(),
                ),
            ]);
        }
        if name == "skin.comp" {
            shader_options.defines.insert(
                "SKIN_COMPUTE_LOCAL_SIZE".to_owned(),
                SKIN_COMPUTE_LOCAL_SIZE.to_string(),
            );
        }
        if name.starts_with("particle_") && name.ends_with(".comp") {
            shader_options.defines.insert(
                "PARTICLE_LOCAL_SIZE".to_owned(),
                PARTICLE_COMPUTE_LOCAL_SIZE.to_string(),
            );
        }
        if name == "cluster.comp" {
            shader_options.defines.insert(
                "MAX_RENDERED_LIGHTS".to_owned(),
                MAX_RENDERED_LIGHTS.to_string(),
            );
            shader_options.defines.insert(
                "CLUSTER_COMPUTE_LOCAL_SIZE".to_owned(),
                CLUSTER_COMPUTE_LOCAL_SIZE.to_string(),
            );
        }
        // Атомарные операции в naga glsl-in 30.0.1 не поддерживаются, поэтому такие шейдеры
        // пишутся на WGSL и компилируются тем же валидатором.
        let mut module = if name.ends_with(".wgsl") {
            naga::front::wgsl::parse_str(&source).unwrap_or_else(|error| {
                panic!("{name}: {}", error.emit_to_string(&source));
            })
        } else {
            frontend
                .parse(&shader_options, &source)
                .unwrap_or_else(|error| {
                    panic!("{name}: {}", error.emit_to_string(&source));
                })
        };
        if name == "exposure_histogram.wgsl" {
            // local_bins и Exposure.histogram имеют один тип. Отделяем его
            // в IR, чтобы Naga сама создала согласованные указатель и ноль.
            for (_, var) in module.global_variables.iter_mut() {
                if var.space == naga::AddressSpace::WorkGroup
                    && var.name.as_deref() == Some("local_bins")
                {
                    let mut ty = module.types[var.ty].clone();
                    ty.name = Some("WorkgroupHistogram".into());
                    var.ty = module.types.insert(ty, naga::Span::UNDEFINED);
                }
            }
        }
        for entry_point in &mut module.entry_points {
            drop_subgroup_barriers(&mut entry_point.function.body);
        }
        for (_, function) in module.functions.iter_mut() {
            drop_subgroup_barriers(&mut function.body);
        }
        let samples_materials = bindless && stage == naga::ShaderStage::Fragment;
        let capabilities = if samples_materials {
            bindless_shader::lower_bindless_textures(&mut module)
                .unwrap_or_else(|error| panic!("{name}: {error}"));
            bindless_shader::bindless_capabilities()
        } else {
            Capabilities::IMMEDIATES
        };
        let info = Validator::new(ValidationFlags::all(), capabilities)
            .validate(&module)
            .unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(&source)));
        // Координаты не переворачиваются: шейдер следует соглашениям Vulkan,
        // а ось Y направляет вверх отрицательная высота viewport в renderer.
        let options = spv::Options {
            flags: spv::Options::default().flags - spv::WriterFlags::ADJUST_COORDINATE_SPACE,
            ..spv::Options::default()
        };
        let mut words = spv::write_vec(&module, &info, &options, None)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        if stage == naga::ShaderStage::Compute {
            fix_workgroup_layout(name, &mut words);
        }
        if samples_materials {
            words = bindless_shader::complete_non_uniform_spirv(&words);
        }
        let output = if mrt {
            output.replace(".spv", ".ssr.spv")
        } else {
            output.to_owned()
        };
        let output = if decals {
            output.replace(".spv", ".decal.spv")
        } else {
            output
        };
        let output = if bindless {
            output.replace(".spv", ".bindless.spv")
        } else {
            output.to_owned()
        };
        let bytes = words
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect::<Vec<_>>();
        fs::write(out_dir.join(&output), bytes)
            .unwrap_or_else(|error| panic!("не удалось записать {output}: {error}"));
    }
}
