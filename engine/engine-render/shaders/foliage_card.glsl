// Shared draw ABI and instance-stable coverage for every card pass.
struct FoliageInstance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CardType { vec4 shape; vec4 distance_cutoff; vec4 wind; vec4 wind_shape; vec4 previous_wind; vec4 previous_time; };
layout(set=3,binding=0,std430) readonly buffer CardCandidates { FoliageInstance values[]; } card_candidates;
layout(set=3,binding=1,std430) readonly buffer CardList { uint values[]; } card_list;
layout(set=3,binding=2,std430) readonly buffer CardTypes { CardType values[]; } card_types;
layout(set=3,binding=3,std430) readonly buffer CardRanges { uvec4 values[]; } card_ranges;
#define FOLIAGE 1
#ifdef BINDLESS
layout(push_constant) uniform CardPush { uint pass_index; uint type_id; uint list_offset; uint material_index; } card_push;
#else
layout(push_constant) uniform CardPush { uint pass_index; uint type_id; uint list_offset; } card_push;
#endif
// SCENE_WIND_SHARED
#ifdef BILLBOARD_TRANSITION
const float BILLBOARD_BAND = 10.0;
const uint FAR_RANGE = 9472u;
// The mesh and the billboard of an instance split the pixels of the transition between them. The
// pattern is fixed to the pixel and the instance, so depth and colour agree.
bool billboard_transition(float distance_to_eye, uint stable_id, uint type_id) {
    float far = clamp((distance_to_eye - card_types.values[type_id].previous_time.w) / BILLBOARD_BAND, 0.0, 1.0);
    vec2 pixel = floor(gl_FragCoord.xy) + vec2(float(stable_id & 63u), float((stable_id >> 6u) & 63u));
    float noise = fract(52.9829189 * fract(dot(pixel, vec2(0.06711056, 0.00583715))));
    return (noise < far) == (card_push.list_offset >= FAR_RANGE);
}
#endif
bool foliage_coverage(float alpha, float distance_to_eye, uint stable_id, uint type_id) {
#ifdef BILLBOARD_TRANSITION
    if (!billboard_transition(distance_to_eye, stable_id, type_id)) return false;
#endif
    vec4 params = card_types.values[type_id].distance_cutoff;
    float fade = params.y > 0.0 ? clamp((params.x - distance_to_eye) / params.y, 0.0, 1.0)
        : float(distance_to_eye <= params.x);
    return alpha >= params.z && float(foliage_hash(stable_id) >> 8u) / 16777216.0 < fade;
}

vec3 foliage_wind(CardType ty, vec3 position, float height, float instance_height) {
    float h = clamp(height, 0.0, 1.0);
    vec3 wind = scene_wind(ty.wind, vec3(ty.wind_shape.xy, ty.distance_cutoff.w), position) * ty.shape.w;
    // Saturating response: at most half the instance height, even at format limits.
    return wind * (0.5 * instance_height / (1.0 + length(wind))) * h*h;
}
