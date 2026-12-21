// Shared draw ABI and instance-stable coverage for every card pass.
struct FoliageInstance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CardType { vec4 shape; vec4 distance_cutoff; vec4 wind; vec4 wind_shape; vec4 previous_wind; vec4 previous_time; };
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

// Smooth world-space value noise advected along the wind direction.
float foliage_wind_value(ivec2 cell) {
    return float(foliage_hash(uint(cell.x) ^ foliage_hash(uint(cell.y))) >> 8u) / 16777216.0;
}
vec3 foliage_wind(CardType ty, vec3 position, float height) {
    if (ty.wind.z == 0.0) return vec3(0.0);
    vec2 q = position.xz * ty.wind_shape.y - ty.wind.xy * ty.wind_shape.x * ty.wind_shape.y;
    ivec2 cell = ivec2(floor(q));
    vec2 f = fract(q); f = f*f*(3.0-2.0*f);
    float noise = mix(mix(foliage_wind_value(cell), foliage_wind_value(cell+ivec2(1,0)), f.x),
        mix(foliage_wind_value(cell+ivec2(0,1)), foliage_wind_value(cell+ivec2(1,1)), f.x), f.y);
    float h = clamp(height, 0.0, 1.0);
    float bend = ty.shape.w * ty.wind.z * (1.0 + ty.wind.w * (2.0*noise-1.0)) * h*h;
    return vec3(ty.wind.x,0.0,ty.wind.y)*bend;
}
