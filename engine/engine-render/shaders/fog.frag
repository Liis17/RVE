#version 450

// Raymarching одного объёма тумана в уменьшенном разрешении. Луч идёт от near-плоскости камеры через
// бокс до ближайшей непрозрачной поверхности или дальней плоскости. Выход: rgb — рассеянный свет, a — пропускание фона.

layout(location = 0) out vec4 out_color;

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

layout(set = 0, binding = 1) uniform texture2DArray shadow_map;
layout(set = 0, binding = 2) uniform samplerShadow shadow_sampler;

struct LocalLightData {
    vec4 position_range;
    vec4 direction_type;
    vec4 color_intensity;
    vec4 cone_params;
    vec4 view_position_range;
    vec4 view_direction;
    uvec4 shadow_params;
    vec4 projector_right;
};

layout(set = 0, binding = 3, std430) readonly buffer LocalLightBuffer {
    LocalLightData lights[];
} local_light_buffer;

struct ClusterRecord {
    uint count;
    uint indices[MAX_CLUSTER_LIGHTS];
};

layout(set = 0, binding = 4, std430) readonly buffer ClusterBuffer {
    ClusterRecord clusters[];
} cluster_buffer;

layout(set = 0, binding = 6, std430) readonly buffer LocalShadowMatrixBuffer {
    mat4 matrices[MAX_LOCAL_SHADOW_LAYERS];
} local_shadow_matrix_buffer;
layout(set = 0, binding = 7) uniform texture2DArray local_shadow_map;
// Картинки проекторов; до первой привязана заглушка 1×1.
layout(set = 0, binding = 9) uniform texture2DArray rve_projector_images;

// Совпадает с упаковкой `FogPlan` в fog.rs.
struct FogVolume {
    // Строки аффинной матрицы: мир → куб [-1, 1].
    vec4 unit_rows[3];
    // xyz — мировые полуразмеры, w — мягкость края в метрах.
    vec4 extent_edge;
    vec4 color_density;
    // x — непрозрачность, y — спад по высоте, z — 1 / период шума, w — сила шума.
    vec4 shape;
    // xyz — смещение первого слоя шума, w — сила рассеяния направленного и локального света.
    vec4 offset_scattering;
    // xyz — смещение второго слоя шума, w — анизотропия.
    vec4 offset_anisotropy;
    // x — шаги, y — тени, z — локальный свет, w — второй слой шума.
    vec4 quality;
};

layout(set = 1, binding = 0, std140) uniform FogVolumes {
    FogVolume volumes[MAX_FOG_VOLUMES];
} fog;
layout(set = 1, binding = 1) uniform texture2D depth_image;
layout(set = 1, binding = 3) uniform texture3D noise_image;
layout(set = 1, binding = 4) uniform sampler noise_sampler;

layout(set = 2, binding = 1) uniform sampler environment_sampler;
layout(set = 2, binding = 2) uniform textureCube irradiance_map;

layout(push_constant) uniform PushConstants {
    // x — индекс объёма, y — делитель разрешения, zw — размер уменьшенной цели.
    uvec4 params;
} push_constants;

const float PI = 3.14159265358979323846;
const float SECOND_LAYER_SCALE = 2.7;
const uint MAX_FOG_LOCAL_LIGHTS = 16u;

vec3 unproject(vec2 ndc, float depth) {
    vec4 world = frame.inverse_view_projection * vec4(ndc, depth, 1.0);
    return world.xyz / world.w;
}

// Упорядоченный паттерн 4×4: размытие с тем же периодом усредняет его без остатка.
float dither(ivec2 pixel) {
    int x = pixel.x & 3;
    int y = pixel.y & 3;
    int value = ((x ^ y) & 1) * 8 + (y & 1) * 4 + (((x ^ y) >> 1) & 1) * 2 + ((y >> 1) & 1);
    return (float(value) + 0.5) / 16.0;
}

// Нормирована так, что изотропная фаза равна единице.
float phase(float cosine, float anisotropy) {
    float squared = anisotropy * anisotropy;
    float denominator = max(1.0 + squared - 2.0 * anisotropy * cosine, 1e-4);
    return (1.0 - squared) / (denominator * sqrt(denominator));
}

float volume_density(FogVolume volume, vec3 position) {
    vec4 world = vec4(position, 1.0);
    vec3 unit = vec3(
        dot(volume.unit_rows[0], world),
        dot(volume.unit_rows[1], world),
        dot(volume.unit_rows[2], world)
    );
    vec3 border = (1.0 - abs(unit)) * volume.extent_edge.xyz;
    float inside = min(border.x, min(border.y, border.z));
    if (inside <= 0.0) {
        return 0.0;
    }
    float density = volume.color_density.w;
    if (volume.extent_edge.w > 0.0) {
        density *= smoothstep(0.0, 1.0, min(inside / volume.extent_edge.w, 1.0));
    }
    float height = (unit.y + 1.0) * volume.extent_edge.y;
    density *= exp(-volume.shape.y * height);
    if (volume.shape.w > 0.0) {
        vec3 base = position * volume.shape.z;
        float noise = textureLod(
            sampler3D(noise_image, noise_sampler), base + volume.offset_scattering.xyz, 0.0
        ).r;
        if (volume.quality.w > 0.5) {
            float detail = textureLod(
                sampler3D(noise_image, noise_sampler),
                base * SECOND_LAYER_SCALE + volume.offset_anisotropy.xyz,
                0.0
            ).g;
            noise = mix(noise, detail, 0.35);
        }
        density *= mix(1.0, 2.0 * smoothstep(0.3, 0.7, noise), volume.shape.w);
    }
    return density;
}

float sun_visibility(vec3 position) {
    if (frame.shadow_params.x < 0.5) {
        return 1.0;
    }
    for (int cascade = 0; cascade < int(frame.shadow_params.z); ++cascade) {
        vec4 clip = frame.shadow_view_projections[cascade] * vec4(position, 1.0);
        if (clip.w == 0.0) {
            continue;
        }
        vec3 ndc = clip.xyz / clip.w;
        vec2 uv = vec2(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y);
        if (any(lessThan(uv, vec2(0.0))) || any(greaterThan(uv, vec2(1.0)))
            || ndc.z < 0.0 || ndc.z > 1.0) {
            continue;
        }
        return texture(
            sampler2DArrayShadow(shadow_map, shadow_sampler),
            vec4(uv, float(cascade), ndc.z - 0.0005)
        );
    }
    return 1.0;
}

uint point_shadow_face_index(vec3 direction) {
    vec3 magnitude = abs(direction);
    if (magnitude.x >= magnitude.y && magnitude.x >= magnitude.z) {
        return direction.x >= 0.0 ? 0u : 1u;
    }
    if (magnitude.y >= magnitude.z) {
        return direction.y >= 0.0 ? 2u : 3u;
    }
    return direction.z >= 0.0 ? 4u : 5u;
}

float local_visibility(uint light_index, vec3 position) {
    uvec4 shadow = local_light_buffer.lights[light_index].shadow_params;
    if (shadow.z == 0u) {
        return 1.0;
    }
    uint layer = shadow.x;
    if (shadow.y == 1u) {
        layer += point_shadow_face_index(
            position - local_light_buffer.lights[light_index].position_range.xyz
        );
    }
    if (layer >= uint(MAX_LOCAL_SHADOW_LAYERS)) {
        return 1.0;
    }
    vec4 clip = local_shadow_matrix_buffer.matrices[layer] * vec4(position, 1.0);
    if (clip.w <= 0.0) {
        return 1.0;
    }
    vec3 ndc = clip.xyz / clip.w;
    if (any(greaterThan(abs(ndc.xy), vec2(1.0))) || ndc.z < 0.0 || ndc.z > 1.0) {
        return 1.0;
    }
    return texture(
        sampler2DArrayShadow(local_shadow_map, shadow_sampler),
        vec4(0.5 + 0.5 * ndc.x, 0.5 - 0.5 * ndc.y, float(layer), ndc.z - 0.0005)
    );
}

// RVE_PROJECTOR_BEGIN: блок одинаков в mesh.frag и fog.frag.
// Флаги shadow_params.w; младшие биты — слой картинки + 1, ноль — белый луч.
const uint RVE_PROJECTOR_LAYER = 255u;
const uint RVE_PROJECTOR_RECT = 256u;

// xy — точка в плоскости картинки: края при ±1, y вверх; z — расстояние вдоль луча.
vec3 rve_projector_point(vec3 ray, vec3 forward, vec3 right, vec2 scale) {
    float depth = dot(ray, forward);
    vec2 offset = vec2(dot(ray, right), dot(ray, cross(right, forward)));
    return vec3(offset * scale / max(depth, 1e-6), depth);
}

// Прямоугольная маска заменяет круговое затухание; edge — начало мягкого края.
float rve_projector_mask(vec3 point, uint flags, float edge) {
    if (point.z <= 0.0) {
        return 0.0;
    }
    if ((flags & RVE_PROJECTOR_RECT) == 0u) {
        return 1.0;
    }
    vec2 side = abs(point.xy);
    if (edge >= 1.0 - 1e-5) {
        return max(side.x, side.y) <= 1.0 ? 1.0 : 0.0;
    }
    vec2 fade = vec2(1.0) - smoothstep(vec2(edge), vec2(1.0), side);
    return fade.x * fade.y;
}
// RVE_PROJECTOR_END

// Множитель света проектора; pixel — ширина пикселя тумана в точке.
vec3 rve_projector_light(uint light_index, uint flags, vec3 ray, float pixel) {
    vec4 right = local_light_buffer.lights[light_index].projector_right;
    vec2 scale = local_light_buffer.lights[light_index].cone_params.zw;
    vec3 point = rve_projector_point(
        ray, local_light_buffer.lights[light_index].direction_type.xyz, right.xyz, scale
    );
    float mask = rve_projector_mask(point, flags, right.w);
    uint layer = flags & RVE_PROJECTOR_LAYER;
    if (mask <= 0.0 || layer == 0u) {
        return vec3(mask);
    }
    float texels = 0.5 * float(textureSize(rve_projector_images, 0).x) * pixel
        * max(scale.x, scale.y) / max(point.z, 1e-6);
    vec4 picture = textureLod(
        sampler2DArray(rve_projector_images, environment_sampler),
        vec3(point.xy * vec2(0.5, -0.5) + vec2(0.5), float(layer - 1u)),
        log2(max(texels, 1.0))
    );
    return mask * picture.rgb * picture.a;
}

vec3 local_lighting(FogVolume volume, vec3 position, vec3 direction, ivec2 tile, float pixel) {
    float view_depth = -(frame.view * vec4(position, 1.0)).z;
    float near_depth = frame.cluster_params.x;
    float far_depth = frame.cluster_params.y;
    float slice = log(max(view_depth, near_depth) / near_depth) / log(far_depth / near_depth);
    int slice_z = clamp(int(slice * float(CLUSTER_GRID_Z)), 0, CLUSTER_GRID_Z - 1);
    uint cluster = uint((slice_z * CLUSTER_GRID_Y + tile.y) * CLUSTER_GRID_X + tile.x);
    uint count = min(cluster_buffer.clusters[cluster].count, MAX_FOG_LOCAL_LIGHTS);
    vec3 sum = vec3(0.0);
    for (uint index = 0u; index < count; ++index) {
        uint light_index = cluster_buffer.clusters[cluster].indices[index];
        if (light_index >= uint(frame.local_light_params.x + 0.5)) {
            continue;
        }
        vec4 position_range = local_light_buffer.lights[light_index].position_range;
        vec4 direction_type = local_light_buffer.lights[light_index].direction_type;
        vec4 cone = local_light_buffer.lights[light_index].cone_params;
        vec3 delta = position_range.xyz - position;
        float distance_squared = max(dot(delta, delta), 1e-6);
        vec3 to_light = delta * inversesqrt(distance_squared);
        float normalized = sqrt(distance_squared) / position_range.w;
        float window = clamp(1.0 - pow(normalized, 4.0), 0.0, 1.0);
        // Нижняя граница расстояния убирает точечную вспышку внутри самого источника.
        float attenuation = window * window / max(distance_squared, 0.05);
        uint projector = local_light_buffer.lights[light_index].shadow_params.w;
        if (direction_type.w > 0.5 && (projector & RVE_PROJECTOR_RECT) == 0u) {
            float ray_cosine = dot(-to_light, direction_type.xyz);
            attenuation *= smoothstep(cone.y, max(cone.x, cone.y + 1e-5), ray_cosine);
        }
        if (attenuation <= 0.0) {
            continue;
        }
        if (volume.quality.y > 0.5) {
            attenuation *= local_visibility(light_index, position);
        }
        vec3 light_color = local_light_buffer.lights[light_index].color_intensity.rgb;
        if (projector != 0u) {
            light_color *= rve_projector_light(light_index, projector, -delta, pixel);
        }
        sum += light_color * attenuation
            * phase(dot(direction, to_light), volume.offset_anisotropy.w);
    }
    return sum;
}

void main() {
    FogVolume volume = fog.volumes[push_constants.params.x];
    ivec2 low_pixel = ivec2(gl_FragCoord.xy);
    int divisor = int(push_constants.params.y);
    ivec2 size = textureSize(depth_image, 0);
    ivec2 pixel = min(low_pixel * divisor + divisor / 2, size - 1);
    vec2 screen = (vec2(pixel) + 0.5) / vec2(size);
    // Матрица без jitter, а глубина растеризована с ним: смещение вычитается, как в skybox.
    vec2 ndc = vec2(screen.x * 2.0 - 1.0, 1.0 - screen.y * 2.0) - frame.render_params.xy;

    vec3 origin = unproject(ndc, 0.0);
    vec3 direction = normalize(unproject(ndc, 0.5) - origin);
    // Ширина пикселя тумана на единице расстояния: по ней выбирается уровень картинки проектора.
    vec2 next_pixel = ndc + vec2(2.0 * float(divisor) / float(size.x), 0.0);
    float pixel_spread = distance(direction, normalize(unproject(next_pixel, 0.5) - origin));

    vec4 world_origin = vec4(origin, 1.0);
    vec3 unit_origin = vec3(
        dot(volume.unit_rows[0], world_origin),
        dot(volume.unit_rows[1], world_origin),
        dot(volume.unit_rows[2], world_origin)
    );
    vec3 unit_direction = vec3(
        dot(volume.unit_rows[0].xyz, direction),
        dot(volume.unit_rows[1].xyz, direction),
        dot(volume.unit_rows[2].xyz, direction)
    );
    vec3 safe_direction = mix(
        vec3(1e-9), unit_direction, greaterThan(abs(unit_direction), vec3(1e-9))
    );
    vec3 first = (-1.0 - unit_origin) / safe_direction;
    vec3 second = (1.0 - unit_origin) / safe_direction;
    vec3 near_planes = min(first, second);
    vec3 far_planes = max(first, second);
    float start = max(max(near_planes.x, max(near_planes.y, near_planes.z)), 0.0);
    float end = min(far_planes.x, min(far_planes.y, far_planes.z));
    float depth = texelFetch(depth_image, pixel, 0).r;
    // Без геометрии глубина равна единице: луч кончается на дальней плоскости, как и сама сцена.
    end = min(end, dot(unproject(ndc, depth) - origin, direction));
    out_color = vec4(0.0, 0.0, 0.0, 1.0);
    if (end <= start) {
        return;
    }

    vec3 to_sun = -normalize(frame.light_direction.xyz);
    vec3 sun = frame.light_color.rgb * volume.offset_scattering.w
        * phase(dot(direction, to_sun), volume.offset_anisotropy.w);
    mat3 world_to_environment = transpose(mat3(frame.environment_rotation));
    vec3 up = world_to_environment * vec3(0.0, 1.0, 0.0);
    vec3 irradiance = 0.5 * (
        textureLod(samplerCube(irradiance_map, environment_sampler), up, 0.0).rgb
        + textureLod(samplerCube(irradiance_map, environment_sampler), -up, 0.0).rgb
    );
    vec3 ambient = irradiance / PI
        * mix(frame.ambient_color.rgb, vec3(frame.environment_params.x), frame.environment_params.z);
    ivec2 tile = clamp(
        ivec2(screen * vec2(float(CLUSTER_GRID_X), float(CLUSTER_GRID_Y))),
        ivec2(0),
        ivec2(CLUSTER_GRID_X - 1, CLUSTER_GRID_Y - 1)
    );

    int steps = int(volume.quality.x);
    float step_length = (end - start) / float(steps);
    float offset = dither(low_pixel);
    vec3 scattered = vec3(0.0);
    float transmittance = 1.0;
    for (int index = 0; index < steps; ++index) {
        vec3 position = origin + direction * (start + (float(index) + offset) * step_length);
        float density = volume_density(volume, position);
        if (density <= 0.0) {
            continue;
        }
        vec3 light = ambient;
        if (volume.quality.y > 0.5) {
            light += sun * sun_visibility(position);
        } else {
            light += sun;
        }
        if (volume.quality.z > 0.5) {
            light += volume.offset_scattering.w
                * local_lighting(
                    volume, position, direction, tile, pixel_spread * distance(position, origin)
                );
        }
        // Аналитический интеграл шага сохраняет энергию при большой оптической толщине.
        float step_transmittance = exp(-density * step_length);
        scattered += transmittance * (1.0 - step_transmittance) * light;
        transmittance *= step_transmittance;
        if (transmittance < 0.005) {
            transmittance = 0.0;
            break;
        }
    }
    float opacity = volume.shape.x;
    out_color = vec4(
        scattered * volume.color_density.rgb * opacity,
        1.0 - (1.0 - transmittance) * opacity
    );
}
