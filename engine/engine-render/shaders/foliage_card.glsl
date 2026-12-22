// Shared draw ABI and instance-stable coverage for every card pass.
struct FoliageInstance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CardType { vec4 shape; vec4 distance_cutoff; vec4 wind; vec4 wind_shape; vec4 previous_wind; vec4 previous_time; };
layout(set=3,binding=0,std430) readonly buffer CardCandidates { FoliageInstance values[]; } card_candidates;
layout(set=3,binding=1,std430) readonly buffer CardList { uint values[]; } card_list;
layout(set=3,binding=2,std430) readonly buffer CardTypes { CardType values[]; } card_types;
layout(set=3,binding=3,std430) readonly buffer CardRanges { uvec4 values[]; } card_ranges;
layout(push_constant) uniform CardPush { uint pass_index; uint type_id; uint list_offset; } card_push;
// SCENE_WIND_SHARED
bool foliage_coverage(float alpha, float distance_to_eye, uint stable_id, uint type_id) {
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
