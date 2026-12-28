// Shared cull ABI: pass/type pairs in fixed order, parts in type/part order. Mesh types with
// billboards own a second pair per pass: its range lies CULL_PASSES * CULL_TYPES entries further.
const uint CULL_TYPES = 256u;
const uint CULL_PASSES = 37u;
const uint CULL_RANGES = 18944u; // near and far pairs; the final counters follow them
const uint CULL_BUDGET = 4194304u;
const uint CULL_LOCAL_SIZE = 64u;
struct Instance { vec3 position; float yaw; float scale; uint normal; uint type_id; uint stable_id; };
struct CullPass { vec4 planes[6]; vec4 light; uvec4 flags; };
// sphere_distance: radius, max distance, first far distance (0: no billboards), last near distance.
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
// index count, first index, signed vertex offset bits, range of the part inside its pass
layout(set=0,binding=8,std430) readonly buffer Parts { uvec4 values[]; } parts;
// counts: passes, parts, types, bit 0: prefix stage; bit 1: far pairs are present.
layout(push_constant) uniform Push { vec4 eye; uvec4 counts; } push;
struct Pair { uint p; uint t; bool far; uint range; uint scratch; };
// Dispatches walk near pairs first, then far pairs, without holes for unused passes.
Pair cull_pair(uint index) {
    uint t=index%push.counts.z;
    uint p=index/push.counts.z;
    bool far=p>=push.counts.x;
    if (far) p-=push.counts.x;
    uint range=(far ? CULL_PASSES*CULL_TYPES : 0u)+p*CULL_TYPES+t;
    return Pair(p,t,far,range,CULL_RANGES+1u+range*64u);
}
bool cull_active(Pair pair) {
    CullType ty=types.values[pair.t];
    return ty.flags.x != 0u && (passes.values[pair.p].flags.x == 0u || ty.flags.y != 0u)
        && (!pair.far || ty.sphere_distance.z > 0.0);
}
float plane_distance(vec4 plane, vec3 position) {
    return (dot(plane.xyz, position) + plane.w) / length(plane.xyz);
}
// The bounding sphere swept along the light to the end of cascade `p` against the main frustum.
// Shaders read the first cascade around a point, so inside the previous one the sweep starts at
// its end. The planes of an orthographic cascade are parallel to its light; 1% of its width covers
// the neighbour texels read by the shadow filter.
bool shadow_reaches_view(vec3 position, float r, uint p) {
    CullPass pass = passes.values[p];
    vec3 light = normalize(pass.planes[4].xyz);
    float to = max(plane_distance(pass.planes[5], position), 0.0) + r;
    float from = 0.0;
    r += 0.02 / min(length(pass.planes[0].xyz), length(pass.planes[2].xyz));
    if (p > 1u && passes.values[p-1u].flags.z != 0u) {
        float inside = plane_distance(passes.values[p-1u].planes[0], position);
        for (uint j=1u; j<5u; j++) inside = min(inside, plane_distance(passes.values[p-1u].planes[j], position));
        if (inside >= r) from = max(plane_distance(passes.values[p-1u].planes[5], position) - r, 0.0);
    }
    for (uint j=0u; j<6u; j++) {
        vec4 plane = passes.values[0].planes[j] / length(passes.values[0].planes[j].xyz);
        float slope = dot(plane.xyz, light);
        if (dot(plane.xyz, position) + plane.w + max(slope * from, slope * to) < -r) return false;
    }
    return true;
}
// Host uploads the CPU reference conservative radius, including scale/align/wind.
// Both forms are chosen by the main camera, in shadow passes too; inside the transition an
// instance is in the near and in the far list.
bool visible(uint index, uint p, uint t, bool far) {
    Instance inst = candidates.values[index];
    CullType ty = types.values[t];
    CullPass pass = passes.values[p];
    if (inst.type_id != t || ty.flags.x == 0u || (pass.flags.x != 0u && ty.flags.y == 0u)) return false;
    float r = ty.sphere_distance.x;
    vec3 delta = inst.position - push.eye.xyz;
    float limit = ty.sphere_distance.y + r;
    float distance_squared = dot(delta, delta);
    if (distance_squared > limit * limit) return false;
    if (ty.sphere_distance.z > 0.0) {
        limit = far ? ty.sphere_distance.z : ty.sphere_distance.w;
        if (far ? distance_squared < limit * limit : distance_squared > limit * limit) return false;
    }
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
    // A cascade needs only the shadows that reach the view of the first pass.
    if (pass.flags.x != 0u && pass.flags.y == 0u && pass.flags.z != 0u && passes.values[0].flags.z != 0u) {
        return shadow_reaches_view(inst.position, r, p);
    }
    return true;
}
