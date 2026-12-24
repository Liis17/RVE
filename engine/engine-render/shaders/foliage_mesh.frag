#version 450
// FOLIAGE_CARD_SHARED
layout(location=12) flat in float in_foliage_distance;
layout(location=13) flat in uint in_foliage_stable_id;
layout(location=14) flat in uint in_foliage_type;
#if defined(DEPTH_ONLY) && (defined(SHADOW_MASK) || (!defined(TREE) && !defined(BILLBOARD_TRANSITION)))
layout(location=1) in vec2 in_uv;
layout(set=1,binding=0) uniform MaterialUniforms { vec4 base_color; vec4 parameters; vec4 emissive; vec4 alpha_parameters; } material;
layout(set=1,binding=1) uniform texture2D card_texture;
layout(set=1,binding=6) uniform sampler card_sampler;
void main() {
    if (!foliage_coverage(1.0,in_foliage_distance,in_foliage_stable_id,in_foliage_type)) discard;
    if (material.alpha_parameters.z > 0.5 && material.alpha_parameters.z < 1.5) {
        float alpha=texture(sampler2D(card_texture,card_sampler),in_uv*material.base_color.w).a*material.alpha_parameters.x;
        if (alpha < material.alpha_parameters.y) discard;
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
    if (material.alpha_parameters.z > 0.5 && material.alpha_parameters.z < 1.5
        && rve_default_surface().opacity < material.alpha_parameters.y) discard;
}
#endif
#endif
