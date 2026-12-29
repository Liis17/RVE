#version 450

layout(location = 0) in vec2 in_grid;

#ifdef TERRAIN_SHADOW
layout(set = 0, binding = 0) uniform FrameUniforms {
    mat4 view_projection;
    mat4 inverse_view_projection;
    mat4 shadow_view_projections[4];
    vec4 light_direction;
    vec4 light_color;
    vec4 ambient_color;
    vec4 shadow_params;
    vec4 camera_position;
    mat4 environment_rotation;
    vec4 environment_params;
    vec4 local_light_params;
    mat4 view;
    vec4 cluster_params;
    mat4 previous_view_projection;
    vec4 render_params;
} frame;

struct TerrainChunkGpu {
    uint layer;
    int base;
    uint palette[8];
    uint palette_padding[2];
    ivec4 tile_cell_origin[8];
    vec4 tile_fraction[8];
    ivec2 global_vertex_origin;
    int far;
    int padding;
};

#ifdef LOCAL_SHADOW
layout(set = 0, binding = 6, std430) readonly buffer LocalShadowMatrixBuffer {
    mat4 matrices[MAX_LOCAL_SHADOW_LAYERS];
} local_shadow_matrix_buffer;
#endif
layout(set = 1, binding = 0) uniform utexture2DArray terrain_chunk_heights;
layout(set = 1, binding = 8) uniform sampler terrain_chunk_sampler;
layout(set = 1, binding = 10, std430) readonly buffer TerrainChunkTable {
    TerrainChunkGpu chunks[];
} terrain_chunk_table;
layout(set = 1, binding = 11, std430) readonly buffer TerrainPatchTable {
    struct TerrainPatchGpu { ivec4 range; uvec4 draw; } patches[];
} terrain_patch_table;
layout(set = 1, binding = 12) uniform utexture2DArray terrain_far_heights;

layout(push_constant) uniform TerrainPushConstants {
    vec4 origin_cell_size;
    vec4 height_lod_camera_shadow;
    ivec4 anchor; // cell x, height step, cell z at the origin
} terrain_push;

#else
layout(location = 0) out vec3 out_normal;
layout(location = 1) out vec2 out_uv;
layout(location = 2) out vec3 out_color;
layout(location = 3) out vec4 out_shadow_clip[4];
layout(location = 7) out vec3 out_world_position;
layout(location = 8) out vec4 out_current_clip;
layout(location = 9) out vec4 out_previous_clip;
layout(location = 10) out vec4 out_tangent;
layout(location = 11) out vec3 out_terrain_local_position;
layout(location = 12) flat out uint out_terrain_lod;
layout(location = 13) flat out uint out_terrain_chunk_slot;

layout(set = 0, binding = 0) uniform FrameUniforms {
    mat4 view_projection;
    mat4 inverse_view_projection;
    mat4 shadow_view_projections[4];
    vec4 light_direction;
    vec4 light_color;
    vec4 ambient_color;
    vec4 shadow_params;
    vec4 camera_position;
    mat4 environment_rotation;
    vec4 environment_params;
    vec4 local_light_params;
    mat4 view;
    vec4 cluster_params;
    mat4 previous_view_projection;
    vec4 render_params;
} frame;

struct TerrainChunkGpu {
    uint layer;
    int base;
    uint palette[8];
    uint palette_padding[2];
    ivec4 tile_cell_origin[8];
    vec4 tile_fraction[8];
    ivec2 global_vertex_origin;
    int far;
    int padding;
};

layout(set = 1, binding = 0) uniform utexture2DArray terrain_chunk_heights;
layout(set = 1, binding = 8) uniform sampler terrain_chunk_sampler;
layout(set = 1, binding = 10, std430) readonly buffer TerrainChunkTable {
    TerrainChunkGpu chunks[];
} terrain_chunk_table;
layout(set = 1, binding = 11, std430) readonly buffer TerrainPatchTable {
    struct TerrainPatchGpu { ivec4 range; uvec4 draw; } patches[];
} terrain_patch_table;
layout(set = 1, binding = 12) uniform utexture2DArray terrain_far_heights;

layout(push_constant) uniform TerrainPushConstants {
    vec4 origin_cell_size;
    vec4 height_lod_camera_shadow;
    ivec4 anchor; // cell x, height step, cell z at the origin
} terrain_push;
#endif

invariant gl_Position;

int terrain_edge_mode(uint edge_modes, int edge, int segment) {
    return int((edge_modes >> uint(edge * 8 + segment * 2)) & 3u);
}

int terrain_height(uint chunk_slot, ivec2 local_cell) {
    int layer = int(terrain_chunk_table.chunks[chunk_slot].layer);
    int source = terrain_chunk_table.chunks[chunk_slot].far;
    if (terrain_push.anchor.w != 0 && source != 0) {
        // R32_UINT carries the bit pattern of the absolute signed quantum.
        return int(texelFetch(usampler2DArray(terrain_far_heights, terrain_chunk_sampler),
            ivec3(local_cell >> (source + 1), layer), 0).r);
    }
    uint stored = terrain_chunk_table.chunks[chunk_slot].far != 0
        ? texelFetch(
            usampler2DArray(terrain_far_heights, terrain_chunk_sampler),
            ivec3(local_cell >> 2, layer),
            0
        ).r
        : texelFetch(
            usampler2DArray(terrain_chunk_heights, terrain_chunk_sampler),
            ivec3(local_cell, layer),
            0
        ).r;
    return terrain_chunk_table.chunks[chunk_slot].base + int(stored);
}

// q - anchor.y as float. The difference of two i32 heights may not fit i32, so whole blocks of 1024
// steps, the grain of the anchor, are subtracted apart; the only rounding is the final addition.
float terrain_height_steps(int q) {
    return float((q >> 10) - (terrain_push.anchor.y >> 10)) * 1024.0 + float(q & 1023);
}

// Indices are reduced to the anchor near the camera as integers, before any float rounding, so
// neighbouring patches still compute a shared vertex identically.
vec3 terrain_world_position(ivec2 global_cell, int q) {
    vec2 horizontal = terrain_push.origin_cell_size.xz
        + vec2(global_cell - terrain_push.anchor.xz) * terrain_push.origin_cell_size.w;
    return vec3(
        horizontal.x,
        terrain_push.origin_cell_size.y + terrain_height_steps(q) * terrain_push.height_lod_camera_shadow.x,
        horizontal.y
    );
}

void main() {
    ivec4 patch_range = terrain_patch_table.patches[gl_InstanceIndex].range;
    uvec4 patch_draw = terrain_patch_table.patches[gl_InstanceIndex].draw;
    uint chunk_slot = patch_draw.x;
    ivec2 chunk_origin = terrain_chunk_table.chunks[chunk_slot].global_vertex_origin;
    int chunk_base = terrain_chunk_table.chunks[chunk_slot].base;
    int level = patch_range.w & 255;
    bool quarter = (patch_range.w & 256) != 0;
    ivec2 offset = ivec2(patch_draw.zw);
    bool hierarchy = terrain_push.anchor.w != 0;
    ivec2 grid = ivec2(in_grid) + (hierarchy ? offset : -offset);
    int grid_width = quarter ? 8 : 16;
    int step = 1 << level;
    ivec2 local_cell = patch_range.xy - chunk_origin + grid * step;
    int q = terrain_height(chunk_slot, local_cell);
    ivec2 target_grid = grid & ivec2(~1);
    float morph = 0.0;
    int edge = -1;
    int segment = 0;
    if (grid.x == 0) {
        edge = 0;
        segment = min(grid.y / 4, quarter ? 1 : 3);
    } else if (grid.x == grid_width) {
        edge = 1;
        segment = min(grid.y / 4, quarter ? 1 : 3);
    } else if (grid.y == 0) {
        edge = 2;
        segment = min(grid.x / 4, quarter ? 1 : 3);
    } else if (grid.y == grid_width) {
        edge = 3;
        segment = min(grid.x / 4, quarter ? 1 : 3);
    }
    int edge_mode = edge < 0 ? 0 : terrain_edge_mode(patch_draw.y, edge, segment);
    vec3 current_world = terrain_world_position(chunk_origin + local_cell, q);
    int target_q = q;
    vec3 target_world = current_world;
    if (target_grid != grid && level < (hierarchy ? 8 : 4) && edge_mode != 2) {
        target_q = terrain_height(chunk_slot, patch_range.xy - chunk_origin + target_grid * step);
        target_world = terrain_world_position(patch_range.xy + target_grid * step, target_q);
        if (edge_mode == 1) {
            morph = 1.0;
        } else {
            vec3 camera = frame.local_light_params.yzw;
            vec3 delta = current_world - camera;
            float distance_to_camera = sqrt(
                delta.x * delta.x + delta.z * delta.z
                    + max(terrain_push.height_lod_camera_shadow.z, 0.0)
                        * max(terrain_push.height_lod_camera_shadow.z, 0.0)
            );
            float range = terrain_push.height_lod_camera_shadow.y * float(1 << level);
            morph = clamp((distance_to_camera - 0.7 * range) / (0.3 * range), 0.0, 1.0);
        }
    }
    vec3 world_position;
    if (target_grid == grid) {
        world_position = current_world;
    } else if (morph >= 1.0) {
        world_position = target_world;
    } else {
        world_position = mix(current_world, target_world, morph);
    }
    // Coarse pages have no triplanar material and no bounded q-base span.
    float local_y = 0.0;
    if (terrain_chunk_table.chunks[chunk_slot].far <= 1) {
        local_y = float(q - chunk_base) * terrain_push.height_lod_camera_shadow.x
            + float(target_q - q) * terrain_push.height_lod_camera_shadow.x * morph;
    }
    vec2 local_xz = vec2(local_cell) * terrain_push.origin_cell_size.w
        + vec2((target_grid - grid) * step) * terrain_push.origin_cell_size.w * morph;
    vec3 local_position = vec3(local_xz.x, local_y, local_xz.y);

#ifdef TERRAIN_SHADOW
#ifdef LOCAL_SHADOW
    int shadow_layer = int(terrain_push.height_lod_camera_shadow.w + 0.5);
    gl_Position = local_shadow_matrix_buffer.matrices[shadow_layer] * vec4(world_position, 1.0);
#else
    int cascade = int(terrain_push.height_lod_camera_shadow.w + 0.5);
    gl_Position = frame.shadow_view_projections[cascade] * vec4(world_position, 1.0);
#endif
#else
    vec4 current_clip = frame.view_projection * vec4(world_position, 1.0);
    gl_Position = current_clip;
    gl_Position.xy += frame.render_params.xy * current_clip.w;
    out_current_clip = current_clip;
    out_previous_clip = frame.previous_view_projection * vec4(world_position, 1.0);
    for (int cascade = 0; cascade < 4; ++cascade) {
        out_shadow_clip[cascade] = frame.shadow_view_projections[cascade] * vec4(world_position, 1.0);
    }
    out_normal = vec3(0.0, 1.0, 0.0);
    out_uv = vec2(local_position.x, local_position.z);
    out_color = vec3(1.0);
    out_world_position = world_position;
    out_tangent = vec4(0.0);
    out_terrain_local_position = local_position;
    out_terrain_lod = hierarchy ? uint(patch_range.w) | 0x80000000u : uint(level);
    out_terrain_chunk_slot = chunk_slot;
#endif
}
