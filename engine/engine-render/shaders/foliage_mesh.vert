#version 450
// FOLIAGE_CARD_SHARED
layout(location=0) in vec3 in_position;
layout(location=1) in vec3 in_normal;
layout(location=2) in vec2 in_uv;
layout(location=3) in vec3 in_color;
layout(location=16) in vec4 in_tangent;
#ifdef TREE
layout(location=4) in vec3 in_tree; // Binding 1: bend, flutter, leaf phase.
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
#ifdef TREE
    vec4 water_time;
    vec4 wind;
    vec4 wind_time;
    vec4 previous_wind;
    vec4 previous_wind_time;
#endif
} frame;
#ifdef TREE
// TREE_WIND_SHARED
#endif
#ifdef LOCAL_SHADOW
layout(set=0,binding=6,std430) readonly buffer LocalMatrices { mat4 matrices[MAX_LOCAL_SHADOW_LAYERS]; } local_matrices;
#endif
layout(location=0) out vec3 out_normal;
layout(location=1) out vec2 out_uv;
layout(location=2) out vec3 out_color;
layout(location=3) out vec4 out_shadow_clip[4];
layout(location=7) out vec3 out_world_position;
layout(location=8) out vec4 out_current_clip;
layout(location=9) out vec4 out_previous_clip;
layout(location=10) out vec4 out_tangent;
layout(location=11) flat out vec2 out_instance_film;
layout(location=12) flat out float out_distance;
layout(location=13) flat out uint out_stable_id;
layout(location=14) flat out uint out_type;
#ifdef BILLBOARD_CROWN
layout(location=15) flat out vec4 out_crown; // Pivot and radius around the trunk.
#endif
invariant gl_Position;
void main() {
    FoliageInstance inst = card_candidates.values[card_list.values[card_ranges.values[card_push.list_offset].y + uint(gl_InstanceIndex)]];
    CardType ty = card_types.values[card_push.type_id];
    vec2 xz = unpackSnorm2x16(inst.normal);
    vec3 normal = normalize(vec3(xz.x, sqrt(max(0.0, 1.0-dot(xz,xz))), xz.y));
    vec3 up = normalize(mix(vec3(0.0,1.0,0.0), normal, ty.shape.z));
    vec3 right = normalize(cross(up, abs(up.z) < 0.99 ? vec3(0.0,0.0,1.0) : vec3(1.0,0.0,0.0)));
    vec3 forward = cross(right,up);
    vec3 local = in_position * inst.scale;
    float c=cos(inst.yaw), s=sin(inst.yaw);
#ifdef TREE
    // The same model matrix and wind as a Mesh Renderer; the wind bend of the type is not used.
    mat3 linear=mat3(right,up,forward)*mat3(c,0.0,-s,0.0,1.0,0.0,s,0.0,c)*inst.scale;
    mat4 model=mat4(vec4(linear[0],0.0),vec4(linear[1],0.0),vec4(linear[2],0.0),vec4(inst.position,1.0));
    vec4 world=model*vec4(in_position+tree_wind(frame.wind,frame.wind_time,frame.water_time.y,model,in_position,in_tree),1.0);
    vec4 previous_world=model*vec4(in_position
        +tree_wind(frame.previous_wind,frame.previous_wind_time,frame.water_time.y,model,in_position,in_tree),1.0);
#else
    vec3 rotated=vec3(c*local.x+s*local.z,local.y,-s*local.x+c*local.z);
    vec4 world=vec4(inst.position + right*rotated.x + up*rotated.y + forward*rotated.z,1.0);
    vec4 previous_world = world;
    CardType previous_type = ty;
    previous_type.wind = ty.previous_wind;
    previous_type.wind_shape.xy = ty.previous_time.xy;
    previous_type.distance_cutoff.w = ty.previous_time.z;
    float instance_height = ty.wind_shape.w > 0.0 ? inst.scale / ty.wind_shape.w : 0.0;
    previous_world.xyz += foliage_wind(previous_type, inst.position, (in_position.y-ty.wind_shape.z)*ty.wind_shape.w, instance_height);
    world.xyz += foliage_wind(ty, inst.position, (in_position.y-ty.wind_shape.z)*ty.wind_shape.w, instance_height);
#endif
    out_current_clip=frame.view_projection*world;
    out_previous_clip=frame.previous_view_projection*previous_world;
#ifdef SHADOW
#ifdef LOCAL_SHADOW
    gl_Position=local_matrices.matrices[card_push.pass_index]*world;
#else
    gl_Position=frame.shadow_view_projections[card_push.pass_index]*world;
#endif
#else
    gl_Position=out_current_clip;
    gl_Position.xy += frame.render_params.xy*gl_Position.w;
#endif
#ifdef SHADOW_PART
    // Drawn without a fragment stage: an instance removed by the fade leaves the clip volume.
    if (!foliage_coverage(1.0,length(inst.position-frame.local_light_params.yzw),inst.stable_id,card_push.type_id))
        gl_Position=vec4(2.0,2.0,2.0,1.0);
#endif
    mat3 yaw=mat3(c,0.0,-s,0.0,1.0,0.0,s,0.0,c);
    mat3 rotation=mat3(right,up,forward)*yaw;
    out_normal=normalize(rotation*in_normal);
    out_uv=in_uv;
    out_color=in_color;
    out_tangent=vec4(rotation*in_tangent.xyz,in_tangent.w);
#ifdef TREE
    out_instance_film=vec2(0.0); // Wetness and ripples come from the material.
#else
    out_instance_film=vec2(1.0);
#endif
    out_world_position=world.xyz;
    for (int i=0;i<4;i++) out_shadow_clip[i]=frame.shadow_view_projections[i]*world;
    out_distance=length(inst.position-frame.local_light_params.yzw);
    out_stable_id=inst.stable_id;
    out_type=card_push.type_id;
#ifdef BILLBOARD_CROWN
    out_crown=vec4(inst.position,ty.shape.x*inst.scale);
#endif
}
