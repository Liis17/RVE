// Shared std430 scatter ABI. Included by build.rs before naga compilation.
const uint FOLIAGE_BUDGET = 1048576u;
const uint FOLIAGE_MAX_TILES = 65536u;
const uint FOLIAGE_TILE_CELLS = 32u;
const uint FOLIAGE_LOCAL_SIZE = 64u;
// Consecutive cells of one lane: FOLIAGE_TILE_CELLS squared / FOLIAGE_LOCAL_SIZE.
const uint FOLIAGE_LANE_CELLS = 16u;
// Tiles are dispatched one workgroup each in rows, below the 65535 group limit.
const uint FOLIAGE_DISPATCH_ROW = 1024u;
struct Tile { ivec2 coord; uint index; uint layer; int base; uint pad0; uint pad1; uint pad2; };
struct FoliageType { vec4 density_scale_distance; uvec4 flags; };
struct Instance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
layout(set=0,binding=0) uniform utexture2DArray foliage_map;
layout(set=0,binding=1) uniform utexture2DArray heights;
layout(set=0,binding=2) uniform sampler nearest_sampler;
layout(set=0,binding=3,std430) readonly buffer Tiles { Tile values[]; } tiles;
// Direct indexed by type id; absent types have flags.x == 0.
layout(set=0,binding=4,std430) readonly buffer Types { FoliageType values[]; } types;
// offset, admitted count, requested count, reserved
layout(set=0,binding=5,std430) buffer Ranges { uvec4 values[]; } ranges;
layout(set=0,binding=6,std430) buffer Candidates { Instance values[]; } candidates;
// total, saturating dropped, truncated, reserved
layout(set=0,binding=7,std430) buffer Counters { uvec4 value; } counters;
layout(push_constant) uniform Push {
    vec4 origin_cell;
    vec4 eye_step;
    uvec4 counts; // x: tiles; yzw: bits of the signed anchor (cell x, height step, cell z)
} push;
// Position of a cell relative to the terrain anchor, reduced as integers before rounding.
vec2 anchored_cell(ivec2 coord, uvec2 cell) {
    return vec2(coord * 256 + ivec2(cell) - ivec2(push.counts.yw));
}
uint tile_index() { return gl_WorkGroupID.y * FOLIAGE_DISPATCH_ROW + gl_WorkGroupID.x; }
uint hash_word(uint x) {
    x ^= x >> 16u; x *= 0x7feb352du;
    x ^= x >> 15u; x *= 0x846ca68bu;
    return x ^ (x >> 16u);
}
float unit_hash(uint x) { return float(hash_word(x) >> 8u) / 16777216.0; }
uint cell_seed(Tile t, uvec2 cell, uint id) {
    uvec2 global = uvec2(t.coord) * 256u + cell;
    return hash_word(global.x) ^ hash_word(global.y + 0x9e3779b9u) ^ hash_word(id);
}
uvec2 tile_cell(Tile t, uint ordinal) {
    return uvec2(t.index % 8u, t.index / 8u) * FOLIAGE_TILE_CELLS
        + uvec2(ordinal % FOLIAGE_TILE_CELLS, ordinal / FOLIAGE_TILE_CELLS);
}
uvec2 map_cell(Tile t, uvec2 cell) {
    return texelFetch(usampler2DArray(foliage_map, nearest_sampler), ivec3(ivec2(cell), int(t.layer)), 0).rg;
}
uint count_cell(Tile t, uvec2 cell, uvec2 entry) {
    if (entry.x == 255u || entry.y == 0u) return 0u;
    FoliageType ty = types.values[entry.x];
    if (ty.flags.x == 0u) return 0u;
    vec2 lo = push.origin_cell.xz + anchored_cell(t.coord, cell) * push.origin_cell.w;
    vec2 delta = push.eye_step.xz - clamp(push.eye_step.xz, lo, lo + vec2(push.origin_cell.w));
    if (dot(delta, delta) > ty.density_scale_distance.w * ty.density_scale_distance.w) return 0u;
    float expected = float(entry.y) / 255.0 * ty.density_scale_distance.x * (push.origin_cell.w * push.origin_cell.w);
    float whole = floor(expected);
    return uint(whole) + uint(floor((expected - whole) + unit_hash(cell_seed(t, cell, entry.x))));
}
float height_at(Tile t, uvec2 cell) {
    uint stored = texelFetch(usampler2DArray(heights, nearest_sampler), ivec3(ivec2(cell), int(t.layer)), 0).r;
    // q - anchor as in terrain.vert: the anchor is a multiple of 1024, their difference may not fit i32.
    int q = t.base + int(stored);
    return (float((q >> 10) - (int(push.counts.z) >> 10)) * 1024.0 + float(q & 1023)) * push.eye_step.w;
}
