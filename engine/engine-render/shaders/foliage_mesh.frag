#version 450
// FOLIAGE_CARD_SHARED
layout(location=12) flat in float in_foliage_distance;
layout(location=13) flat in uint in_foliage_stable_id;
layout(location=14) flat in uint in_foliage_type;
#if defined(DEPTH_ONLY) && (defined(SHADOW_MASK) || (!defined(TREE) && !defined(BILLBOARD_TRANSITION)))
layout(location=1) in vec2 in_uv;
#ifdef BINDLESS
// BINDLESS_MATERIAL_SHARED
#define card_sample(uv) RVE_SAMPLE(RVE_BASE_COLOR_TEXTURE,uv,0.0)
#else
layout(set=1,binding=0) uniform MaterialUniforms { vec4 base_color; vec4 parameters; vec4 emissive; vec4 alpha_parameters; } material;
layout(set=1,binding=1) uniform texture2D card_texture;
layout(set=1,binding=6) uniform sampler card_sampler;
#define RVE_MATERIAL material
#define card_sample(uv) texture(sampler2D(card_texture,card_sampler),uv)
#endif
void main() {
    if (!foliage_coverage(1.0,in_foliage_distance,in_foliage_stable_id,in_foliage_type)) discard;
    if (RVE_MATERIAL.alpha_parameters.z > 0.5 && RVE_MATERIAL.alpha_parameters.z < 1.5) {
        float alpha=card_sample(in_uv*RVE_MATERIAL.base_color.w).a*RVE_MATERIAL.alpha_parameters.x;
        if (alpha < RVE_MATERIAL.alpha_parameters.y) discard;
    }
}
#else
#define FOLIAGE_MESH 1
#define NO_SCREEN_AO 1
#define in_foliage_alpha 1.0
// FOLIAGE_CARD_LIT
#ifdef DEPTH_ONLY
// Colour is drawn with an EQUAL depth test, so the mask must sample albedo exactly as colour does.
void main() {
    if (!foliage_coverage(1.0,in_foliage_distance,in_foliage_stable_id,in_foliage_type)) discard;
    if (RVE_MATERIAL.alpha_parameters.z > 0.5 && RVE_MATERIAL.alpha_parameters.z < 1.5
        && rve_default_surface().opacity < RVE_MATERIAL.alpha_parameters.y) discard;
}
#endif
#endif
