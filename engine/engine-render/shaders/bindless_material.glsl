// Set 1 of the bindless path, included by every shader that reads a material.
// src/bindless_shader.rs turns rve_bindless_textures into an array and writes the helper bodies.
struct RveMaterialRecord { // 448 bytes, see material_record_bytes
    vec4 base_color;
    vec4 parameters;
    vec4 emissive;
    vec4 alpha_parameters;
    vec4 film_parameters; // x: fill; y: real height map assigned; z: ripple strength
    vec4 tree_parameters; // x: leaves; y: pixelated albedo; z: translucency
    vec4 rve_user_values[16];
    vec4 uv_scales[2];
    // Base color, metallic-roughness, normal, emissive, occlusion, roughness, metallic, then the
    // eight user slots, the last of which is the height map of Lit. The final word is reserved.
    uvec4 rve_textures[4];
};
layout(set = 1, binding = 0) uniform texture2D rve_bindless_textures;
layout(set = 1, binding = 1) uniform sampler rve_bindless_sampler;
layout(set = 1, binding = 2, std430) readonly buffer RveMaterialRecords {
    RveMaterialRecord rve_records[];
} rve_materials;
#ifdef FOLIAGE
#define RVE_MATERIAL_INDEX card_push.material_index
#else
layout(location = 12) flat in uint rve_in_material_index;
#define RVE_MATERIAL_INDEX rve_in_material_index
#endif
#define RVE_MATERIAL rve_materials.rve_records[RVE_MATERIAL_INDEX]
#define RVE_USER_VALUES RVE_MATERIAL.rve_user_values
#define RVE_UV_SCALES RVE_MATERIAL.uv_scales

vec4 rve_bindless_sample(uint index, vec2 uv, float bias) { return vec4(0.0); }
vec4 rve_bindless_sample_lod(uint index, vec2 uv, float level) { return vec4(0.0); }
vec4 rve_bindless_sample_grad(uint index, vec2 uv, vec2 grad_x, vec2 grad_y) { return vec4(0.0); }
uvec2 rve_bindless_texture_size(uint index) { return uvec2(0u); }

#define RVE_TEXTURE uint
#define RVE_SAMPLE(map, uv, bias) rve_bindless_sample(map, uv, bias)
#define RVE_SAMPLE_LOD(map, uv, level) rve_bindless_sample_lod(map, uv, level)
#define RVE_SAMPLE_GRAD(map, uv, grad_x, grad_y) rve_bindless_sample_grad(map, uv, grad_x, grad_y)
#define RVE_TEXTURE_SIZE(map) vec2(rve_bindless_texture_size(map))
#define RVE_BASE_COLOR_TEXTURE RVE_MATERIAL.rve_textures[0].x
#define RVE_METALLIC_ROUGHNESS_TEXTURE RVE_MATERIAL.rve_textures[0].y
#define RVE_NORMAL_TEXTURE RVE_MATERIAL.rve_textures[0].z
#define RVE_EMISSIVE_TEXTURE RVE_MATERIAL.rve_textures[0].w
#define RVE_OCCLUSION_TEXTURE RVE_MATERIAL.rve_textures[1].x
#define RVE_ROUGHNESS_TEXTURE RVE_MATERIAL.rve_textures[1].y
#define RVE_METALLIC_TEXTURE RVE_MATERIAL.rve_textures[1].z
#define RVE_USER_TEXTURE0 RVE_MATERIAL.rve_textures[1].w
#define RVE_USER_TEXTURE1 RVE_MATERIAL.rve_textures[2].x
#define RVE_USER_TEXTURE2 RVE_MATERIAL.rve_textures[2].y
#define RVE_USER_TEXTURE3 RVE_MATERIAL.rve_textures[2].z
#define RVE_USER_TEXTURE4 RVE_MATERIAL.rve_textures[2].w
#define RVE_USER_TEXTURE5 RVE_MATERIAL.rve_textures[3].x
#define RVE_USER_TEXTURE6 RVE_MATERIAL.rve_textures[3].y
#define RVE_USER_TEXTURE7 RVE_MATERIAL.rve_textures[3].z
