#version 450

// Восстановление тумана по глубине. FOG_BLUR убирает паттерн 4×4 шагов луча в уменьшенной цели;
// без него шейдер увеличивает результат до размера кадра и смешивается с цветом сцены.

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

#ifndef FOG_BLUR
// Совпадает с `FogVolume` в fog.frag.
struct FogVolume {
    vec4 unit_rows[3];
    vec4 extent_edge;
    vec4 color_density;
    vec4 shape;
    vec4 offset_scattering;
    vec4 offset_anisotropy;
    vec4 quality;
};

layout(set = 1, binding = 0, std140) uniform FogVolumes {
    FogVolume volumes[MAX_FOG_VOLUMES];
} fog;
#endif
layout(set = 1, binding = 1) uniform texture2D depth_image;
layout(set = 1, binding = 2) uniform texture2D fog_image;

layout(push_constant) uniform PushConstants {
    // x — число объёмов (нужно увеличению), y — делитель разрешения, zw — размер уменьшенной цели.
    uvec4 params;
} push_constants;

float linear_depth(ivec2 pixel) {
    ivec2 size = textureSize(depth_image, 0);
    float depth = texelFetch(depth_image, clamp(pixel, ivec2(0), size - 1), 0).r;
    float near = frame.cluster_params.x;
    float far = frame.cluster_params.y;
    vec3 w_row = vec3(
        frame.view_projection[0][3], frame.view_projection[1][3], frame.view_projection[2][3]
    );
    if (dot(w_row, w_row) < 1e-12) {
        return near + depth * (far - near);
    }
    return near * far / max(far - depth * (far - near), 1e-6);
}

#ifndef FOG_BLUR
// Наибольшее относительное расхождение глубин, при котором отсчёт относится к той же поверхности.
const float SAME_SURFACE = 0.1;

vec3 unproject(vec2 ndc, float depth) {
    vec4 world = frame.inverse_view_projection * vec4(ndc, depth, 1.0);
    return world.xyz / world.w;
}

// Оптическая толщина боксов до поверхности пикселя без шума и спадов: годится для отношения двух лучей.
float optical_depth(ivec2 pixel) {
    ivec2 size = textureSize(depth_image, 0);
    pixel = clamp(pixel, ivec2(0), size - 1);
    vec2 screen = (vec2(pixel) + 0.5) / vec2(size);
    vec2 ndc = vec2(screen.x * 2.0 - 1.0, 1.0 - screen.y * 2.0) - frame.render_params.xy;
    vec3 origin = unproject(ndc, 0.0);
    vec3 path = unproject(ndc, texelFetch(depth_image, pixel, 0).r) - origin;
    float path_length = length(path);
    float sum = 0.0;
    for (uint index = 0u; index < push_constants.params.x; ++index) {
        float start = 0.0;
        float end = 1.0;
        for (int axis = 0; axis < 3; ++axis) {
            vec4 row = fog.volumes[index].unit_rows[axis];
            float unit_origin = dot(row, vec4(origin, 1.0));
            float unit_path = dot(row.xyz, path);
            if (abs(unit_path) < 1e-9) {
                unit_path = 1e-9;
            }
            float first = (-1.0 - unit_origin) / unit_path;
            float second = (1.0 - unit_origin) / unit_path;
            start = max(start, min(first, second));
            end = min(end, max(first, second));
        }
        sum += max(end - start, 0.0) * path_length * fog.volumes[index].color_density.w;
    }
    return sum;
}

// Переносит туман отсчёта на поверхность другой глубины: толщина меняется в `ratio` раз.
vec4 rescale(vec4 value, float ratio) {
    if (ratio <= 0.0) {
        return vec4(0.0, 0.0, 0.0, 1.0);
    }
    float transmittance = pow(max(value.a, 1e-4), ratio);
    return vec4(
        value.rgb * (1.0 - transmittance) / max(1.0 - value.a, 1e-4), transmittance
    );
}
#endif

void main() {
    int divisor = int(push_constants.params.y);
    ivec2 last = ivec2(push_constants.params.zw) - 1;
    ivec2 pixel = ivec2(gl_FragCoord.xy);
    vec4 sum = vec4(0.0);
    float total = 0.0;
#ifdef FOG_BLUR
    float center = linear_depth(pixel * divisor + divisor / 2);
    for (int y = -2; y <= 2; ++y) {
        for (int x = -2; x <= 2; ++x) {
            ivec2 tap = clamp(pixel + ivec2(x, y), ivec2(0), last);
            float relative = (linear_depth(tap * divisor + divisor / 2) - center) / (0.08 * center);
            // Крайние отсчёты берутся с половинным весом: окно ровно в один период паттерна.
            float weight = (abs(x) == 2 ? 0.5 : 1.0) * (abs(y) == 2 ? 0.5 : 1.0)
                / (1.0 + relative * relative);
            sum += texelFetch(fog_image, tap, 0) * weight;
            total += weight;
        }
    }
#else
    float center = linear_depth(pixel);
    vec2 position = vec2(pixel - divisor / 2) / float(divisor);
    ivec2 base = ivec2(floor(position));
    vec2 fraction = position - vec2(base);
    float nearest = 1e9;
    ivec2 nearest_tap = base;
    for (int y = 0; y <= 1; ++y) {
        for (int x = 0; x <= 1; ++x) {
            ivec2 tap = clamp(base + ivec2(x, y), ivec2(0), last);
            float bilinear = (x == 1 ? fraction.x : 1.0 - fraction.x)
                * (y == 1 ? fraction.y : 1.0 - fraction.y);
            float difference = abs(linear_depth(tap * divisor + divisor / 2) - center) / center;
            if (difference < nearest) {
                nearest = difference;
                nearest_tap = tap;
            }
            float weight = (bilinear + 1e-3) / (0.02 + difference);
            sum += texelFetch(fog_image, tap, 0) * weight;
            total += weight;
        }
    }
#endif
    out_color = sum / total;
#ifndef FOG_BLUR
    // Тонкий предмет может не попасть ни в один отсчёт: туман фона пересчитывается на его глубину.
    if (nearest > SAME_SURFACE) {
        float sampled = optical_depth(nearest_tap * divisor + divisor / 2);
        if (sampled > 0.0) {
            out_color = rescale(
                texelFetch(fog_image, nearest_tap, 0), min(optical_depth(pixel) / sampled, 1.0)
            );
        }
    }
#endif
}
