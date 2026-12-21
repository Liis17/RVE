// Shared draw ABI and instance-stable coverage for every card pass.
struct FoliageInstance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CardType { vec4 shape; vec4 distance_cutoff; };
layout(set=3,binding=0,std430) readonly buffer CardCandidates { FoliageInstance values[]; } card_candidates;
layout(set=3,binding=1,std430) readonly buffer CardList { uint values[]; } card_list;
layout(set=3,binding=2,std430) readonly buffer CardTypes { CardType values[]; } card_types;
layout(set=3,binding=3,std430) readonly buffer CardRanges { uvec4 values[]; } card_ranges;
layout(push_constant) uniform CardPush { uint pass_index; uint type_id; uint list_offset; } card_push;
uint foliage_hash(uint x) {
    x ^= x >> 16u; x *= 0x7feb352du;
    x ^= x >> 15u; x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}
bool foliage_coverage(float alpha, float distance_to_eye, uint stable_id, uint type_id) {
    vec4 params = card_types.values[type_id].distance_cutoff;
    float fade = params.y > 0.0 ? clamp((params.x - distance_to_eye) / params.y, 0.0, 1.0)
        : float(distance_to_eye <= params.x);
    return alpha >= params.z && float(foliage_hash(stable_id) >> 8u) / 16777216.0 < fade;
}
