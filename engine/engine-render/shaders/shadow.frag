#version 450

layout(location = 0) in vec2 in_uv;

#ifdef BINDLESS
// BINDLESS_MATERIAL_SHARED
#define shadow_base_color(uv) RVE_SAMPLE(RVE_BASE_COLOR_TEXTURE, uv, 0.0)
#else
layout(set = 1, binding = 0) uniform MaterialUniforms {
    vec4 base_color;
    vec4 parameters;
    vec4 emissive;
    vec4 alpha_parameters;
} material;
layout(set = 1, binding = 1) uniform texture2D base_color_texture;
layout(set = 1, binding = 6) uniform sampler material_sampler;
#define RVE_MATERIAL material
#define shadow_base_color(uv) texture(sampler2D(base_color_texture, material_sampler), uv)
#endif

void main() {
    if (RVE_MATERIAL.alpha_parameters.z > 0.5 && RVE_MATERIAL.alpha_parameters.z < 1.5) {
        float alpha = shadow_base_color(in_uv * RVE_MATERIAL.base_color.w).a
            * RVE_MATERIAL.alpha_parameters.x;
        if (alpha < RVE_MATERIAL.alpha_parameters.y) {
            discard;
        }
    }
}
