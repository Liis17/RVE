// foliage_card.glsl and tree_wind.glsl both include this file.
#ifndef SCENE_WIND_INCLUDED
#define SCENE_WIND_INCLUDED
uint foliage_hash(uint x) {
    x ^= x >> 16u; x *= 0x7feb352du;
    x ^= x >> 15u; x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}
// Smooth world-space value noise advected along the wind direction.
float foliage_wind_value(ivec2 cell) {
    return float(foliage_hash((uint(cell.x) & 255u) ^ foliage_hash(uint(cell.y) & 255u)) >> 8u) / 16777216.0;
}
vec3 scene_wind(vec4 wind, vec3 wind_time, vec3 position) {
    if (wind.z == 0.0) return vec3(0.0);
    vec2 q = position.xz * wind_time.z - wind_time.xy;
    ivec2 cell = ivec2(floor(q));
    vec2 f = fract(q); f = f*f*(3.0-2.0*f);
    float noise = mix(mix(foliage_wind_value(cell), foliage_wind_value(cell+ivec2(1,0)), f.x),
        mix(foliage_wind_value(cell+ivec2(0,1)), foliage_wind_value(cell+ivec2(1,1)), f.x), f.y);
    float amount = wind.z * (1.0 + wind.w * (2.0*noise-1.0));
    return vec3(wind.x,0.0,wind.y)*amount;
}
#endif
