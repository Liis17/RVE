#version 450

// Меш на каждую живую частицу: instance — смещение слота от начала живого диапазона.

layout(location = 0) in vec3 in_position;
layout(location = 2) in vec2 in_uv;
#ifndef SHADOW
layout(location = 1) in vec3 in_normal;
layout(location = 3) in vec3 in_color;
layout(location = 16) in vec4 in_tangent;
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

#ifdef LOCAL_SHADOW
layout(set = 0, binding = 6, std430) readonly buffer LocalShadowMatrixBuffer {
    mat4 matrices[MAX_LOCAL_SHADOW_LAYERS];
} local_shadow_matrix_buffer;
#endif

// Параметры эмиттера; совпадает с EmitterParamsGpu в particles.rs.
layout(set = 3, binding = 0, std140) uniform EmitterParams {
    vec4 shape;
    vec4 box_extents;
    vec4 lifetime_speed;
    vec4 size_rotation;
    vec4 angular_drag;
    vec4 gravity;
    vec4 color_times;
    vec4 color_values[4];
    vec4 size_times;
    vec4 size_values;
    vec4 flipbook;
    vec4 collision;
    uvec4 counts;
} emitter;

// Совпадает с ParticleGpu в particles.rs.
struct Particle {
    vec4 position_age;
    vec4 velocity_life;
    vec4 params;
};

layout(set = 3, binding = 1, std430) readonly buffer ParticleBuffer {
    Particle particles[];
} particle_buffer;

// Совпадает с MeshPushGpu в particle_mesh_gpu.rs (64 байта). Фрагментный шейдер читает `params.x`.
layout(push_constant) uniform MeshPush {
    // x — уровень LOD (всегда 0), y — каскад или слой тени, z — первый слот, w — ёмкость.
    uvec4 params;
    // xyz — центр модели, w — шаг симуляции этого кадра.
    vec4 center_step;
    // xy — живые wetness и ripple_strength, z — индекс материала bindless.
    vec4 film_material;
    // Сдвиг базы эмиттера в координаты вида.
    vec4 view_offset;
} push;

#ifdef SHADOW
layout(location = 0) out vec2 out_uv;
#else
layout(location = 0) out vec3 out_normal;
layout(location = 1) out vec2 out_uv;
layout(location = 2) out vec3 out_color;
layout(location = 3) out vec4 out_shadow_clip[4];
layout(location = 7) out vec3 out_world_position;
layout(location = 8) out vec4 out_current_clip;
layout(location = 9) out vec4 out_previous_clip;
layout(location = 10) out vec4 out_tangent;
layout(location = 11) flat out vec2 out_instance_film;
#endif
#ifdef BINDLESS
layout(location = 12) flat out uint out_material_index;
#endif

// Цвет по кривой жизни; альфа у меша не действует.
vec3 sample_color(float t) {
    uint count = emitter.counts.x;
    if (count == 0u) {
        return vec3(1.0);
    }
    if (count == 1u || t <= emitter.color_times.x) {
        return emitter.color_values[0].rgb;
    }
    for (uint i = 1u; i < count; ++i) {
        float next_time = emitter.color_times[i];
        if (t <= next_time) {
            float previous_time = emitter.color_times[i - 1u];
            float weight = (t - previous_time) / max(next_time - previous_time, 1e-6);
            return mix(emitter.color_values[i - 1u].rgb, emitter.color_values[i].rgb, weight);
        }
    }
    return emitter.color_values[count - 1u].rgb;
}

// Множитель размера по кривой жизни; без ключей размер не меняется.
float sample_size(float t) {
    uint count = emitter.counts.y;
    if (count == 0u) {
        return 1.0;
    }
    if (count == 1u || t <= emitter.size_times.x) {
        return emitter.size_values.x;
    }
    for (uint i = 1u; i < count; ++i) {
        float next_time = emitter.size_times[i];
        if (t <= next_time) {
            float previous_time = emitter.size_times[i - 1u];
            float weight = (t - previous_time) / max(next_time - previous_time, 1e-6);
            return mix(emitter.size_values[i - 1u], emitter.size_values[i], weight);
        }
    }
    return emitter.size_values[count - 1u];
}

uint pcg_hash(uint input_value) {
    uint state = input_value * 747796405u + 2891336453u;
    uint word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

// Поворот на `angle` вокруг единичной оси.
mat3 axis_rotation(vec3 axis, float angle) {
    float s = sin(angle);
    float c = cos(angle);
    vec3 t = axis * (1.0 - c);
    return mat3(
        vec3(t.x * axis.x + c, t.x * axis.y + s * axis.z, t.x * axis.z - s * axis.y),
        vec3(t.y * axis.x - s * axis.z, t.y * axis.y + c, t.y * axis.z + s * axis.x),
        vec3(t.z * axis.x + s * axis.y, t.z * axis.y - s * axis.x, t.z * axis.z + c));
}

vec3 unit_vector(float first, float second) {
    float z = 2.0 * first - 1.0;
    float phi = 6.28318530718 * second;
    float radial = sqrt(max(0.0, 1.0 - z * z));
    return vec3(radial * cos(phi), z, radial * sin(phi));
}

void main() {
    uint slot = (push.params.z + uint(gl_InstanceIndex)) % push.params.w;
    Particle particle = particle_buffer.particles[slot];
    float age = particle.position_age.w;
    float lifetime = particle.velocity_life.w;
#ifdef BINDLESS
    out_material_index = uint(push.film_material.z);
#endif
    out_uv = in_uv;
#ifndef SHADOW
    out_instance_film = push.film_material.xy;
#endif
    if (age < 0.0 || age >= lifetime) {
        // Мёртвая или ещё не рождённая частица: все вершины вне clip volume.
        gl_Position = vec4(0.0, 0.0, -2.0, 1.0);
#ifndef SHADOW
        out_normal = vec3(0.0, 1.0, 0.0);
        out_color = vec3(0.0);
        for (int cascade = 0; cascade < 4; ++cascade) {
            out_shadow_clip[cascade] = vec4(0.0);
        }
        out_world_position = vec3(0.0);
        out_current_clip = vec4(0.0, 0.0, 0.0, 1.0);
        out_previous_clip = vec4(0.0, 0.0, 0.0, 1.0);
        out_tangent = vec4(0.0);
#endif
        return;
    }
    float life = clamp(age / lifetime, 0.0, 1.0);

    // Ось вращения и начальная ориентация зависят только от случайного числа частицы.
    uint hash = pcg_hash(floatBitsToUint(particle.params.w));
    float random[5];
    for (int i = 0; i < 5; ++i) {
        random[i] = float(hash >> 8u) / 16777216.0;
        hash = pcg_hash(hash);
    }
    vec3 axis = unit_vector(random[0], random[1]);
    mat3 initial = axis_rotation(unit_vector(random[2], random[3]), 6.28318530718 * random[4]);
    mat3 rotation = axis_rotation(axis, particle.params.y) * initial;

    // Отрицательный размер — признак замершей частицы, см. particle_sim.comp.
    vec3 local = (in_position - push.center_step.xyz) * (abs(particle.params.x) * sample_size(life));
    vec3 center = particle.position_age.xyz + push.view_offset.xyz;
    vec4 world_position = vec4(center + rotation * local, 1.0);
#ifdef SHADOW
#ifdef LOCAL_SHADOW
    gl_Position = local_shadow_matrix_buffer.matrices[push.params.y] * world_position;
#else
    gl_Position = frame.shadow_view_projections[push.params.y] * world_position;
#endif
#else
    float step = push.center_step.w;
    mat3 previous_rotation =
        axis_rotation(axis, particle.params.y - particle.params.z * step) * initial;
    vec4 previous_position = vec4(center - particle.velocity_life.xyz * step
        + previous_rotation * local, 1.0);
    out_current_clip = frame.view_projection * world_position;
    out_previous_clip = frame.previous_view_projection * previous_position;
    gl_Position = out_current_clip;
    gl_Position.xy += frame.render_params.xy * out_current_clip.w;
    for (int cascade = 0; cascade < 4; ++cascade) {
        out_shadow_clip[cascade] = frame.shadow_view_projections[cascade] * world_position;
    }
    out_world_position = world_position.xyz;
    out_normal = rotation * in_normal;
    out_color = in_color * sample_color(life);
    out_tangent = vec4(rotation * in_tangent.xyz, in_tangent.w);
#endif
}
