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

layout(set = 1, binding = 1) uniform texture2D depth_image;
layout(set = 1, binding = 2) uniform texture2D fog_image;

layout(push_constant) uniform PushConstants {
    // x — индекс объёма (не используется), y — делитель разрешения, zw — размер уменьшенной цели.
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
    for (int y = 0; y <= 1; ++y) {
        for (int x = 0; x <= 1; ++x) {
            ivec2 tap = clamp(base + ivec2(x, y), ivec2(0), last);
            float bilinear = (x == 1 ? fraction.x : 1.0 - fraction.x)
                * (y == 1 ? fraction.y : 1.0 - fraction.y);
            float difference = abs(linear_depth(tap * divisor + divisor / 2) - center) / center;
            float weight = (bilinear + 1e-3) / (0.02 + difference);
            sum += texelFetch(fog_image, tap, 0) * weight;
            total += weight;
        }
    }
#endif
    out_color = sum / total;
}
