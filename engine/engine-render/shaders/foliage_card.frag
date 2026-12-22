#version 450
// FOLIAGE_CARD_SHARED
layout(location=12) flat in float in_foliage_distance;
layout(location=13) flat in uint in_foliage_stable_id;
layout(location=14) flat in uint in_foliage_type;
#ifdef DEPTH_ONLY
layout(location=1) in vec2 in_uv;
layout(set=1,binding=1) uniform texture2D card_texture;
layout(set=1,binding=6) uniform sampler card_sampler;
void main() {
    float alpha=texture(sampler2D(card_texture,card_sampler),in_uv).a;
    if (!foliage_coverage(alpha,in_foliage_distance,in_foliage_stable_id,in_foliage_type)) discard;
}
#else
#define FOLIAGE_CARD 1
#define NO_SCREEN_AO 1
#define in_foliage_alpha texture(sampler2D(base_color_texture,material_sampler),in_uv).a
// FOLIAGE_CARD_LIT
#endif
