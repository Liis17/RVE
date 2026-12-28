//! Runtime compilation for user-authored surface shaders.

use std::fmt;

use super::TextureColorSpace;
use super::bindless_shader::{
    bindless_capabilities, complete_non_uniform_spirv, lower_bindless_textures,
};
use naga::back::spv;
use naga::front::glsl;
use naga::valid::{Capabilities, ValidationFlags, Validator};

const FRAGMENT_TEMPLATE: &str = include_str!("../shaders/mesh.frag");
const BINDLESS_MATERIAL: &str = include_str!("../shaders/bindless_material.glsl");
const BINDLESS_MARKER: &str = "// BINDLESS_MATERIAL_SHARED";
const INSERTION_MARKER: &str = "// CUSTOM_SURFACE_INSERTION_POINT";

/// Lighting model used by the common mesh lighting pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceLighting {
    Lit,
    Unlit,
}

/// Data type of a user-declared surface property.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfacePropertyKind {
    Float,
    Vec2,
    Vec3,
    Vec4,
    Color,
    Texture,
}

/// Texture fallback used when a material leaves a shader texture property empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceTextureFallback {
    White,
    Black,
    Normal,
}

/// A property compiled into the renderer's fixed user-data bindings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceProperty {
    pub name: String,
    pub kind: SurfacePropertyKind,
    pub slot: usize,
    pub color_space: Option<TextureColorSpace>,
    pub fallback: SurfaceTextureFallback,
}

/// Renderer-independent shader input. Slots are assigned by `engine-scene`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceShaderSource {
    pub lighting: SurfaceLighting,
    pub properties: Vec<SurfaceProperty>,
    pub code: String,
}

/// Runtime SPIR-V variants. Opaque is also used for the post-prepass pipeline.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledSurfaceShader {
    pub opaque: Vec<u32>,
    pub mask: Vec<u32>,
    pub blend: Vec<u32>,
}

/// Shader compilation error, with a user-source line when Naga can locate it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderCompileError {
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for ShaderCompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(line) = self.line {
            write!(f, "строка {line}: {}", self.message)
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for ShaderCompileError {}

/// Compiles a surface shader without a Vulkan device, for materials with their own descriptor set.
pub fn compile_surface_shader(
    source: &SurfaceShaderSource,
) -> Result<CompiledSurfaceShader, ShaderCompileError> {
    compile_surface_shader_for(source, false)
}

/// `bindless` selects how the shader reads its material: from the shared arrays or from a set of
/// its own. The user code is the same.
pub(crate) fn compile_surface_shader_for(
    source: &SurfaceShaderSource,
    bindless: bool,
) -> Result<CompiledSurfaceShader, ShaderCompileError> {
    compile_surface_variant(source, bindless, false)
}

pub(crate) fn compile_surface_variant(
    source: &SurfaceShaderSource,
    bindless: bool,
    mrt: bool,
) -> Result<CompiledSurfaceShader, ShaderCompileError> {
    let (shader, user_start_line, user_end_line, lighting_define) =
        surface_template(source, bindless, mrt, false)?;
    let opaque = compile_variant(
        &shader,
        user_start_line,
        user_end_line,
        lighting_define,
        None,
        bindless,
    )?;
    let mask = compile_variant(
        &shader,
        user_start_line,
        user_end_line,
        lighting_define,
        Some(("ALPHA_MASK", "1")),
        bindless,
    )?;
    let blend = compile_variant(
        &shader,
        user_start_line,
        user_end_line,
        lighting_define,
        Some(("ALPHA_BLEND", "1")),
        bindless,
    )?;
    Ok(CompiledSurfaceShader {
        opaque,
        mask,
        blend,
    })
}

pub(crate) fn compile_decal_surface(
    source: &SurfaceShaderSource,
    bindless: bool,
    mrt: bool,
) -> Result<Vec<u32>, ShaderCompileError> {
    let (shader, start, end, lighting) = surface_template(source, bindless, mrt, true)?;
    compile_variant(&shader, start, end, lighting, None, bindless)
}

type SurfaceTemplate = (String, usize, usize, Option<(&'static str, &'static str)>);

fn surface_template(
    source: &SurfaceShaderSource,
    bindless: bool,
    mrt: bool,
    decals: bool,
) -> Result<SurfaceTemplate, ShaderCompileError> {
    let template = if bindless {
        FRAGMENT_TEMPLATE.replace(BINDLESS_MARKER, BINDLESS_MATERIAL)
    } else {
        FRAGMENT_TEMPLATE.to_owned()
    };
    let template = if mrt {
        template.replacen("#version 450", "#version 450\n#define rve_ssr_mrt 1", 1)
    } else {
        template
    };
    let template = if decals {
        template.replacen(
            INSERTION_MARKER,
            "// CUSTOM_SURFACE_INSERTION_POINT\n#define rve_decals 1",
            1,
        )
    } else {
        template
    };
    let (shader, user_start_line, user_end_line) = inject_surface_source(&template, source)?;
    let lighting_define = match source.lighting {
        SurfaceLighting::Lit => None,
        SurfaceLighting::Unlit => Some(("UNLIT", "1")),
    };
    Ok((shader, user_start_line, user_end_line, lighting_define))
}

fn inject_surface_source(
    template: &str,
    source: &SurfaceShaderSource,
) -> Result<(String, usize, usize), ShaderCompileError> {
    let marker = template
        .find(INSERTION_MARKER)
        .ok_or_else(|| ShaderCompileError {
            line: None,
            message: "mesh.frag не содержит маркер custom surface".to_owned(),
        })?;
    let mut helpers = String::new();
    let mut defines = String::new();
    let mut undefs = String::new();
    for property in &source.properties {
        match property.kind {
            SurfacePropertyKind::Texture => {
                if property.slot >= 8 {
                    return Err(ShaderCompileError {
                        line: None,
                        message: format!("текстура {} имеет неверный слот", property.name),
                    });
                }
                helpers.push_str(&format!(
                    "vec4 sample_{}(vec2 uv) {{ return RVE_SAMPLE(RVE_USER_TEXTURE{}, uv * rve_texture_scale({}), frame.render_params.z); }}\n",
                    property.name, property.slot, property.slot
                ));
            }
            kind => {
                if property.slot >= 16 {
                    return Err(ShaderCompileError {
                        line: None,
                        message: format!("свойство {} имеет неверный слот", property.name),
                    });
                }
                let swizzle = match kind {
                    SurfacePropertyKind::Float => ".x",
                    SurfacePropertyKind::Vec2 => ".xy",
                    SurfacePropertyKind::Vec3 | SurfacePropertyKind::Color => ".rgb",
                    SurfacePropertyKind::Vec4 => "",
                    SurfacePropertyKind::Texture => unreachable!(),
                };
                defines.push_str(&format!(
                    "#define {} (RVE_USER_VALUES[{}]{})\n",
                    property.name, property.slot, swizzle
                ));
                undefs.push_str(&format!("#undef {}\n", property.name));
            }
        }
    }
    let prefix = &template[..marker];
    let suffix = &template[marker + INSERTION_MARKER.len()..];
    let user_start_line = prefix.matches('\n').count()
        + helpers.matches('\n').count()
        + defines.matches('\n').count()
        + 1;
    let user_end_line = user_start_line + source.code.lines().count().saturating_sub(1);
    let mut generated = String::with_capacity(
        template.len() + helpers.len() + defines.len() + undefs.len() + source.code.len(),
    );
    generated.push_str(prefix);
    generated.push_str(&helpers);
    generated.push_str(&defines);
    generated.push_str(&source.code);
    if !source.code.ends_with('\n') {
        generated.push('\n');
    }
    generated.push_str(&undefs);
    generated.push_str(suffix);
    Ok((generated, user_start_line, user_end_line))
}

fn compile_variant(
    source: &str,
    user_start_line: usize,
    user_end_line: usize,
    lighting: Option<(&str, &str)>,
    alpha: Option<(&str, &str)>,
    bindless: bool,
) -> Result<Vec<u32>, ShaderCompileError> {
    let mut options = glsl::Options::from(naga::ShaderStage::Fragment);
    options.defines.extend([
        ("CUSTOM_SURFACE".to_owned(), "1".to_owned()),
        (
            "MAX_CLUSTER_LIGHTS".to_owned(),
            super::MAX_CLUSTER_LIGHTS.to_string(),
        ),
        (
            "CLUSTER_GRID_X".to_owned(),
            super::CLUSTER_GRID_X.to_string(),
        ),
        (
            "CLUSTER_GRID_Y".to_owned(),
            super::CLUSTER_GRID_Y.to_string(),
        ),
        (
            "CLUSTER_GRID_Z".to_owned(),
            super::CLUSTER_GRID_Z.to_string(),
        ),
        (
            "MAX_LOCAL_SHADOW_LAYERS".to_owned(),
            super::MAX_LOCAL_SHADOW_LAYERS.to_string(),
        ),
        (
            "LOCAL_SHADOW_MAP_RESOLUTION".to_owned(),
            super::LOCAL_SHADOW_MAP_RESOLUTION.to_string(),
        ),
    ]);
    if bindless {
        options
            .defines
            .insert("BINDLESS".to_owned(), "1".to_owned());
    }
    if let Some((name, value)) = lighting {
        options.defines.insert(name.to_owned(), value.to_owned());
    }
    if let Some((name, value)) = alpha {
        options.defines.insert(name.to_owned(), value.to_owned());
        options
            .defines
            .insert("NO_SCREEN_AO".to_owned(), "1".to_owned());
    }
    let mut frontend = glsl::Frontend::default();
    let mut module = frontend.parse(&options, source).map_err(|errors| {
        let first = errors.errors.first();
        let location = first.and_then(|error| error.location(source));
        let line = location.and_then(|location| {
            let line = location.line_number as usize;
            if (user_start_line..=user_end_line).contains(&line) {
                Some(line - user_start_line + 1)
            } else {
                None
            }
        });
        ShaderCompileError {
            line,
            message: errors.emit_to_string(source),
        }
    })?;
    let capabilities = if bindless {
        lower_bindless_textures(&mut module).map_err(|message| ShaderCompileError {
            line: None,
            message,
        })?;
        bindless_capabilities()
    } else {
        Capabilities::IMMEDIATES
    };
    let info = Validator::new(ValidationFlags::all(), capabilities)
        .validate(&module)
        .map_err(|error| ShaderCompileError {
            line: None,
            message: error.to_string(),
        })?;
    let options = spv::Options {
        flags: spv::Options::default().flags - spv::WriterFlags::ADJUST_COORDINATE_SPACE,
        ..spv::Options::default()
    };
    let words =
        spv::write_vec(&module, &info, &options, None).map_err(|error| ShaderCompileError {
            line: None,
            message: error.to_string(),
        })?;
    Ok(if bindless {
        complete_non_uniform_spirv(&words)
    } else {
        words
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(lighting: SurfaceLighting, code: &str) -> SurfaceShaderSource {
        SurfaceShaderSource {
            lighting,
            properties: vec![SurfaceProperty {
                name: "tint".to_owned(),
                kind: SurfacePropertyKind::Color,
                slot: 0,
                color_space: None,
                fallback: SurfaceTextureFallback::White,
            }],
            code: code.to_owned(),
        }
    }

    #[test]
    fn template_shader_compiles_all_lighting_and_alpha_variants() {
        let code = "void surface(inout Surface s) { s.albedo *= tint; s.opacity *= clamp(1.0 - s.position.y * 0.1, 0.0, 1.0); s.normal = rve_perturb_normal(vec3(0.0, 0.0, 1.0)); }";
        for lighting in [SurfaceLighting::Lit, SurfaceLighting::Unlit] {
            for bindless in [false, true] {
                let mrt = compile_surface_variant(&source(lighting, code), bindless, true).unwrap();
                let variants =
                    compile_surface_shader_for(&source(lighting, code), bindless).unwrap();
                for (use_mrt, base) in [(true, &mrt), (false, &variants)] {
                    let projected =
                        compile_decal_surface(&source(lighting, code), bindless, use_mrt).unwrap();
                    assert_ne!(projected, base.opaque);
                }
                assert_ne!(mrt.opaque, variants.opaque);
                assert_ne!(mrt.mask, variants.mask);
                for words in [&variants.opaque, &variants.mask, &variants.blend] {
                    assert_eq!(words.first(), Some(&0x0723_0203));
                }
            }
        }
    }

    #[test]
    fn texture_accessors_and_name_colliding_with_template_compile() {
        let mut source = source(
            SurfaceLighting::Lit,
            "void surface(inout Surface s) { s.albedo *= base_color.rgb; s.albedo *= sample_albedo(s.uv).rgb; }",
        );
        source.properties = vec![
            SurfaceProperty {
                name: "base_color".to_owned(),
                kind: SurfacePropertyKind::Color,
                slot: 0,
                color_space: None,
                fallback: SurfaceTextureFallback::White,
            },
            SurfaceProperty {
                name: "albedo".to_owned(),
                kind: SurfacePropertyKind::Texture,
                slot: 0,
                color_space: Some(TextureColorSpace::Srgb),
                fallback: SurfaceTextureFallback::White,
            },
        ];
        for bindless in [false, true] {
            compile_surface_shader_for(&source, bindless).unwrap();
        }
    }

    #[test]
    fn texture_named_ssr_mrt_keeps_the_template_outputs() {
        let mut shader = source(
            SurfaceLighting::Lit,
            "void surface(inout Surface s) { s.albedo *= sample_SSR_MRT(s.uv).rgb; }",
        );
        shader.properties = vec![SurfaceProperty {
            name: "SSR_MRT".to_owned(),
            kind: SurfacePropertyKind::Texture,
            slot: 0,
            color_space: Some(TextureColorSpace::Srgb),
            fallback: SurfaceTextureFallback::White,
        }];
        let (generated, ..) = inject_surface_source(FRAGMENT_TEMPLATE, &shader).unwrap();
        assert!(!generated.contains("#undef SSR_MRT"));
        for bindless in [false, true] {
            let mrt = compile_surface_variant(&shader, bindless, true).unwrap();
            let regular = compile_surface_shader_for(&shader, bindless).unwrap();
            assert_ne!(mrt.opaque, regular.opaque);
            assert_ne!(mrt.mask, regular.mask);
        }
    }

    #[test]
    fn custom_height_named_texture_retains_its_eighth_slot() {
        let mut shader = source(
            SurfaceLighting::Lit,
            "void surface(inout Surface s) { s.albedo *= sample_height_texture(s.uv).rgb; }",
        );
        shader.properties = vec![SurfaceProperty {
            name: "height_texture".to_owned(),
            kind: SurfacePropertyKind::Texture,
            slot: 7,
            color_space: Some(TextureColorSpace::Linear),
            fallback: SurfaceTextureFallback::White,
        }];
        for bindless in [false, true] {
            compile_surface_shader_for(&shader, bindless).unwrap();
        }
    }

    #[test]
    fn syntax_error_reports_user_source_line() {
        for bindless in [false, true] {
            let error = compile_surface_shader_for(
                &source(
                    SurfaceLighting::Lit,
                    "void surface(inout Surface s) {\n  s.albedo = vec3(;\n}",
                ),
                bindless,
            )
            .unwrap_err();
            assert_eq!(error.line, Some(2));
        }
    }
}
