#version 450

// Вершины ленты уже в мировых координатах. Выходы совпадают с mesh.vert.
layout(location = 0) in vec3 in_position;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec2 in_uv;
layout(location = 3) in vec4 in_tangent;
layout(location = 4) in vec4 in_color;

layout(location = 0) out vec3 out_normal;
layout(location = 1) out vec2 out_uv;
layout(location = 2) out vec4 out_color;
layout(location = 3) out vec4 out_shadow_clip[4];
layout(location = 7) out vec3 out_world_position;
layout(location = 8) out vec4 out_current_clip;
layout(location = 9) out vec4 out_previous_clip;
layout(location = 10) out vec4 out_tangent;
layout(location = 11) flat out vec2 out_instance_film;
#ifdef BINDLESS
layout(location = 12) flat out uint out_material_index;
#endif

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

// params.z — номер записи материала для bindless-пути.
layout(push_constant) uniform PushConstants {
    uvec4 params;
} push_constants;

void main() {
    vec4 world_position = vec4(in_position, 1.0);
    vec4 current_clip = frame.view_projection * world_position;
    gl_Position = current_clip;
    gl_Position.xy += frame.render_params.xy * current_clip.w;
    out_current_clip = current_clip;
    out_previous_clip = current_clip;
    for (int cascade = 0; cascade < 4; ++cascade) {
        out_shadow_clip[cascade] = frame.shadow_view_projections[cascade] * world_position;
    }
    out_world_position = in_position;
    out_instance_film = vec2(0.0);
#ifdef BINDLESS
    out_material_index = push_constants.params.z;
#endif
    out_normal = in_normal;
    out_uv = in_uv;
    out_color = in_color;
    out_tangent = in_tangent;
}
