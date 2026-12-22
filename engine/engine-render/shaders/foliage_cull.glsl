// Shared cull ABI: pass/type pairs in fixed order, parts in type/part order.
const uint CULL_TYPES = 256u;
const uint CULL_PASSES = 37u;
const uint CULL_BUDGET = 4194304u;
const uint CULL_LOCAL_SIZE = 64u;
struct Instance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CullPass { vec4 planes[6]; vec4 light; uvec4 flags; };
struct CullType { vec4 sphere_distance; uvec4 flags; };
struct Indirect { uint index_count; uint instance_count; uint first_index; int vertex_offset; uint first_instance; };
layout(set=0,binding=0,std430) readonly buffer Candidates { Instance values[]; } candidates;
layout(set=0,binding=1,std430) readonly buffer Tiles { uvec4 values[]; } tiles;
layout(set=0,binding=2,std430) readonly buffer TileIndices { uint values[]; } tile_indices;
layout(set=0,binding=3,std430) readonly buffer Passes { CullPass values[]; } passes;
layout(set=0,binding=4,std430) readonly buffer Types { CullType values[]; } types;
// requested count, offset, admitted count, reserved; final entry holds dropped.
layout(set=0,binding=5,std430) buffer Counts { uvec4 values[]; } cull_counts;
layout(set=0,binding=6,std430) buffer Arena { uint values[]; } arena;
layout(set=0,binding=7,std430) buffer Commands { Indirect values[]; } commands;
// index count, first index, signed vertex offset bits, type id
layout(set=0,binding=8,std430) readonly buffer Parts { uvec4 values[]; } parts;
layout(push_constant) uniform Push { vec4 eye; uvec4 counts; } push;
// Host uploads the CPU reference conservative radius, including scale/align/wind.
bool visible(uint index, uint p, uint t) {
    Instance inst = candidates.values[index];
    CullType ty = types.values[t];
    CullPass pass = passes.values[p];
    if (inst.type_id != t || ty.flags.x == 0u || (pass.flags.x != 0u && ty.flags.y == 0u)) return false;
    float r = ty.sphere_distance.x;
    vec3 delta = inst.position - push.eye.xyz;
    float limit = ty.sphere_distance.y + r;
    if (dot(delta, delta) > limit * limit) return false;
    if (pass.flags.y != 0u) {
        delta = inst.position - pass.light.xyz;
        limit = pass.light.w + r;
        if (dot(delta, delta) > limit * limit) return false;
    }
    if (pass.flags.z != 0u) {
        for (uint j=0u; j<6u; j++) {
            vec4 plane = pass.planes[j];
            float n = length(plane.xyz);
            if (n <= 1.1920929e-7 || isinf(n) || isnan(n)) return true;
            float distance = (dot(plane.xyz, inst.position) + plane.w) / n;
            if (isnan(distance) || isinf(distance)) return true;
            if (distance < -r) return false;
        }
    }
    return true;
}
