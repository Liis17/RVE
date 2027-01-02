#version 450

#if !defined(TERRAIN) && !defined(CUSTOM_SURFACE) && !defined(UNLIT)
#define RVE_LIT_WATER_FILM
#endif

layout(location = 0) in vec3 in_normal;
layout(location = 1) in vec2 in_uv;
#ifdef RIBBON
layout(location = 2) in vec4 in_color;
#else
layout(location = 2) in vec3 in_color;
#endif
layout(location = 3) in vec4 in_shadow_clip[4];
layout(location = 7) in vec3 in_world_position;
layout(location = 8) in vec4 in_current_clip;
layout(location = 9) in vec4 in_previous_clip;
// Tangent из vertex shader: xyz — направление ∂P/∂u в мире, w — знак bitangent.
layout(location = 10) in vec4 in_tangent;
#ifdef RVE_LIT_WATER_FILM
layout(location = 11) flat in vec2 in_instance_film;
#endif
#ifdef TERRAIN
layout(location = 11) in vec3 in_terrain_local_position;
layout(location = 12) flat in uint in_terrain_lod;
layout(location = 13) flat in uint in_terrain_chunk_slot;
#endif

#ifndef DEPTH_ONLY
layout(location = 0) out vec4 out_color;
#ifdef RIBBON
vec2 out_velocity; // the ribbon pass has no velocity attachment
#else
layout(location = 1) out vec2 out_velocity;
#ifdef rve_ssr_mrt
layout(location = 2) out vec4 ssr_normal;
layout(location = 3) out vec4 ssr_factor;
layout(location = 4) out vec4 ssr_fallback;
#endif
#endif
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
    vec4 water_time; // x: wrapped phase in radians; other frame layouts keep the same prefix
    vec4 wind;
    vec4 wind_time;
    vec4 previous_wind;
    vec4 previous_wind_time;
    vec4 view_origin; // xyz: world metres of the view origin; w: first ripple phase
    vec4 ripple_phases; // the other four ripple phases of the view origin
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
#ifndef NO_SCREEN_AO
// Экранный AO цели; при выключенном эффекте привязана 1×1 белая текстура.
layout(set = 0, binding = 8) uniform texture2D ao_image;
#endif

#ifndef TERRAIN
#ifdef BINDLESS
// BINDLESS_MATERIAL_SHARED
#else
layout(set = 1, binding = 0) uniform MaterialUniforms {
    vec4 base_color;
    vec4 parameters;
    vec4 emissive;
    vec4 alpha_parameters;
    vec4 film_parameters; // x: fill; y: real height map assigned; z: ripple strength
#ifdef TREE
    vec4 tree_parameters; // x: leaves; y: pixelated albedo; z: translucency
#endif
} material;
layout(set = 1, binding = 1) uniform texture2D base_color_texture;
layout(set = 1, binding = 2) uniform texture2D metallic_roughness_texture;
layout(set = 1, binding = 3) uniform texture2D normal_texture;
layout(set = 1, binding = 4) uniform texture2D emissive_texture;
layout(set = 1, binding = 5) uniform texture2D occlusion_texture;
layout(set = 1, binding = 6) uniform sampler material_sampler;
layout(set = 1, binding = 7) uniform UserMaterialUniforms {
    vec4 values[16];
    vec4 uv_scales[2];
} rve_user;
layout(set = 1, binding = 8) uniform texture2D rve_user_texture0;
layout(set = 1, binding = 9) uniform texture2D rve_user_texture1;
layout(set = 1, binding = 10) uniform texture2D rve_user_texture2;
layout(set = 1, binding = 11) uniform texture2D rve_user_texture3;
layout(set = 1, binding = 12) uniform texture2D rve_user_texture4;
layout(set = 1, binding = 13) uniform texture2D rve_user_texture5;
layout(set = 1, binding = 14) uniform texture2D rve_user_texture6;
#ifdef CUSTOM_SURFACE
layout(set = 1, binding = 15) uniform texture2D rve_user_texture7;
#else
layout(set = 1, binding = 15) uniform texture2D rve_lit_height_texture;
#endif
layout(set = 1, binding = 16) uniform texture2D roughness_texture;
layout(set = 1, binding = 17) uniform texture2D metallic_texture;
#define RVE_MATERIAL material
#define RVE_USER_VALUES rve_user.values
#define RVE_UV_SCALES rve_user.uv_scales
#define RVE_TEXTURE texture2D
#define RVE_SAMPLE(map, uv, bias) texture(sampler2D(map, material_sampler), uv, bias)
#define RVE_SAMPLE_LOD(map, uv, level) textureLod(sampler2D(map, material_sampler), uv, level)
#define RVE_SAMPLE_GRAD(map, uv, grad_x, grad_y) textureGrad(sampler2D(map, material_sampler), uv, grad_x, grad_y)
#define RVE_TEXTURE_SIZE(map) vec2(textureSize(map, 0))
#define RVE_BASE_COLOR_TEXTURE base_color_texture
#define RVE_METALLIC_ROUGHNESS_TEXTURE metallic_roughness_texture
#define RVE_NORMAL_TEXTURE normal_texture
#define RVE_EMISSIVE_TEXTURE emissive_texture
#define RVE_OCCLUSION_TEXTURE occlusion_texture
#define RVE_ROUGHNESS_TEXTURE roughness_texture
#define RVE_METALLIC_TEXTURE metallic_texture
#define RVE_USER_TEXTURE0 rve_user_texture0
#define RVE_USER_TEXTURE1 rve_user_texture1
#define RVE_USER_TEXTURE2 rve_user_texture2
#define RVE_USER_TEXTURE3 rve_user_texture3
#define RVE_USER_TEXTURE4 rve_user_texture4
#define RVE_USER_TEXTURE5 rve_user_texture5
#define RVE_USER_TEXTURE6 rve_user_texture6
#ifdef CUSTOM_SURFACE
#define RVE_USER_TEXTURE7 rve_user_texture7
#else
#define RVE_USER_TEXTURE7 rve_lit_height_texture
#endif
#endif
float rve_texture_scale(int slot) { return RVE_UV_SCALES[slot / 4][slot % 4]; }
#else
layout(set = 1, binding = 0) uniform utexture2DArray terrain_chunk_heights;
layout(set = 1, binding = 1) uniform texture2DArray terrain_chunk_normals;
layout(set = 1, binding = 2) uniform texture2DArray terrain_chunk_weights_0;
layout(set = 1, binding = 3) uniform texture2DArray terrain_chunk_weights_1;
layout(set = 1, binding = 4) uniform texture2DArray terrain_layer_albedo;
layout(set = 1, binding = 5) uniform texture2DArray terrain_layer_normals;
layout(set = 1, binding = 6) uniform texture2DArray terrain_layer_heights;
layout(set = 1, binding = 7) uniform sampler terrain_material_sampler;
layout(set = 1, binding = 8) uniform sampler terrain_chunk_sampler;

struct TerrainLayerGpu {
    float tiling;
    float roughness;
    uint variation;
    uint has_height;
    vec4 mean_albedo;
};
layout(set = 1, binding = 9, std140) uniform TerrainLayerParams {
    vec4 terrain_params;
    TerrainLayerGpu terrain_layers[32];
} terrain_layer_params;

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
layout(set = 1, binding = 10, std430) readonly buffer TerrainChunkTable {
    TerrainChunkGpu chunks[];
} terrain_chunk_table;
layout(set = 1, binding = 13) uniform texture2DArray terrain_far_normals;
layout(set = 1, binding = 14) uniform texture2DArray terrain_far_weights_0;
layout(set = 1, binding = 15) uniform texture2DArray terrain_far_weights_1;
#endif

// Positions inside the engine are relative to a view origin near the camera, so they stay exact far
// from the world origin. The eye in the same coordinates is local_light_params.yzw.
vec3 rve_view_eye() { return frame.local_light_params.yzw; }

// Vector from the camera to the fragment in world axes, exact at any distance from the origin.
vec3 rve_camera_relative_position() { return in_world_position - rve_view_eye(); }

struct Surface {
    vec2 uv;
    vec3 position;
    vec3 albedo;
    float opacity;
    vec3 geometric_normal;
    vec3 normal;
    float metallic;
    float roughness;
    float occlusion;
    vec3 emissive;
#ifdef RVE_LIT_WATER_FILM
    float water_coverage;
#endif
};

layout(set = 2, binding = 0) uniform texture2DArray probe_faces;
layout(set = 2, binding = 1) uniform sampler environment_sampler;
layout(set = 2, binding = 2) uniform textureCube irradiance_map;
layout(set = 2, binding = 3) uniform textureCube prefiltered_map;
layout(set = 2, binding = 4) uniform texture2D brdf_lut;
layout(set = 2, binding = 5) uniform sampler brdf_sampler;
struct ProbeVolume {
    vec4 center_blend;
    vec4 axis_x;
    vec4 axis_y;
    vec4 axis_z;
};
layout(set = 2, binding = 7, std140) uniform ProbeTable {
    vec4 counts;
    ProbeVolume volumes[8];
} probe_table;

#ifdef TERRAIN
layout(push_constant) uniform TerrainPushConstants {
    vec4 origin_cell_size;
    vec4 height_lod_camera_shadow;
} terrain_push;
#elif !defined(BILLBOARD_TRANSITION) && !(defined(FOLIAGE) && defined(BINDLESS)) // which read the push block of foliage
// params.x — уровень LOD для отладочного вида; одинаков у всех экземпляров вызова.
layout(push_constant) uniform PushConstants {
    uvec4 params;
} push_constants;
#endif

const float PI = 3.14159265358979323846;

vec3 safe_normalize(vec3 value, vec3 fallback) {
    float length_squared = dot(value, value);
    if (isnan(length_squared) || isinf(length_squared) || length_squared <= 1e-20) {
        return fallback;
    }
    return value * inversesqrt(length_squared);
}

// The table is ordered by stable object key. Strict comparisons preserve ties.
vec4 select_probes(vec3 point) {
    vec2 weights = vec2(0.0);
    vec2 slots = vec2(0.0);
    for (int i = 0; i < int(probe_table.counts.x); ++i) {
        ProbeVolume p = probe_table.volumes[i];
        vec3 offset = point - p.center_blend.xyz;
        vec3 local = offset * mat3(p.axis_x.xyz, p.axis_y.xyz, p.axis_z.xyz);
        vec3 remaining = vec3(p.axis_x.w, p.axis_y.w, p.axis_z.w) - abs(local);
        float depth = p.axis_x.w < 0.0 ? p.axis_y.w - length(offset)
            : min(remaining.x, min(remaining.y, remaining.z));
        if (depth < 0.0) continue;
        float weight = p.center_blend.w > 0.0 ? min(depth / p.center_blend.w, 1.0) : 1.0;
        if (weight > weights.x) {
            weights = vec2(weight, weights.x);
            slots = vec2(float(i), slots.x);
        } else if (weight > weights.y) {
            weights.y = weight;
            slots.y = float(i);
        }
    }
    return vec4(slots, weights / max(1.0, weights.x + weights.y));
}

vec3 sample_probe(int slot, vec3 point, vec3 ray, float lod) {
    ProbeVolume p = probe_table.volumes[slot];
    vec3 offset = point - p.center_blend.xyz;
    float t = 1e30;
    if (p.axis_x.w < 0.0) {
        float b = dot(offset, ray);
        t = -b + sqrt(max(0.0, b*b + p.axis_y.w*p.axis_y.w - dot(offset, offset)));
    } else {
        mat3 axes = mat3(p.axis_x.xyz, p.axis_y.xyz, p.axis_z.xyz);
        vec3 origin = offset * axes;
        vec3 v = ray * axes;
        vec3 bounds = vec3(p.axis_x.w, p.axis_y.w, p.axis_z.w);
        for (int i = 0; i < 3; ++i) {
            if (v[i] != 0.0) t = min(t, (sign(v[i])*bounds[i] - origin[i]) / v[i]);
        }
    }
    vec3 d = t > 0.0 ? safe_normalize(offset + ray*t, ray) : ray;
    // Same face order and orientation as prefilter.comp. A 2D array needs no imageCubeArray.
    vec3 a = abs(d);
    vec2 uv;
    int face;
    if (a.x >= a.y && a.x >= a.z) {
        face = d.x > 0.0 ? 0 : 1;
        uv = vec2(-sign(d.x)*d.z, -d.y) / a.x;
    } else if (a.y >= a.z) {
        face = d.y > 0.0 ? 2 : 3;
        uv = vec2(d.x, sign(d.y)*d.z) / a.y;
    } else {
        face = d.z > 0.0 ? 4 : 5;
        uv = vec2(sign(d.z)*d.x, -d.y) / a.z;
    }
    return textureLod(sampler2DArray(probe_faces, environment_sampler),
        vec3(uv*0.5 + 0.5, float(6*slot + face)), lod).rgb;
}

vec3 probe_radiance(vec4 pair, vec3 fallback, vec3 point, vec3 ray, float lod) {
    vec3 result = fallback * max(0.0, 1.0 - pair.z - pair.w);
    if (pair.z > 0.0) result += pair.z * sample_probe(int(pair.x), point, ray, lod);
    if (pair.w > 0.0) result += pair.w * sample_probe(int(pair.y), point, ray, lod);
    return result;
}

float distribution_ggx(float normal_dot_half_input, float alpha) {
    float normal_dot_half = clamp(normal_dot_half_input, 0.0, 1.0);
    float alpha_squared = alpha * alpha;
    float denominator = (1.0 - normal_dot_half * normal_dot_half)
        + alpha_squared * normal_dot_half * normal_dot_half;
    denominator = max(denominator, alpha_squared);
    return alpha_squared / (PI * denominator * denominator);
}

float visibility_smith_ggx_correlated(float normal_dot_light, float normal_dot_view, float alpha) {
    float alpha_squared = alpha * alpha;
    float lambda_view = normal_dot_light * sqrt(max(
        normal_dot_view * normal_dot_view * (1.0 - alpha_squared) + alpha_squared,
        0.0
    ));
    float lambda_light = normal_dot_view * sqrt(max(
        normal_dot_light * normal_dot_light * (1.0 - alpha_squared) + alpha_squared,
        0.0
    ));
    return 0.5 / max(lambda_view + lambda_light, 1e-6);
}

vec3 fresnel_schlick(float view_dot_half, vec3 f0) {
    float factor = pow(1.0 - clamp(view_dot_half, 0.0, 1.0), 5.0);
    return f0 + (1.0 - f0) * factor;
}

#ifdef RVE_LIT_WATER_FILM
// Water (IOR ~1.333), not an extra metallic highlight on top of the original BRDF.
const float FILM_F0 = 0.0204;
const float FILM_ROUGHNESS = 0.16;
float film_fresnel(float cosine) {
    return FILM_F0 + (1.0 - FILM_F0) * pow(1.0 - clamp(cosine, 0.0, 1.0), 5.0);
}

vec3 ripple_wave(vec3 direction, float wave_number, float phase, float slope,
                 vec3 position_dx, vec3 position_dy) {
    vec3 k = direction * wave_number;
    // Attenuate unresolved crests before reaching Nyquist, including at grazing angles.
    float pixel_span = abs(dot(k, position_dx)) + abs(dot(k, position_dy));
    if (pixel_span >= 2.5) {
        return vec3(0.0);
    }
    float fade = 1.0 - smoothstep(0.8, 2.5, pixel_span);
    return direction * (slope * fade * cos(dot(k, in_world_position) + phase));
}

vec3 water_ripple_normal(vec3 calm_normal, float amount, vec3 position_dx, vec3 position_dy) {
    // Mix different spatial wavelengths/directions, independent of UV or object seams.
    // Integral cycle counts keep every wave continuous when the shared time phase wraps.
    // The phases of the view origin keep the waves in place when the origin changes.
    float t = frame.water_time.x;
    vec3 slope = ripple_wave(vec3(0.94, 0.26, 0.22), 22.0, 67.0*t + frame.view_origin.w, 0.21, position_dx, position_dy)
        + ripple_wave(vec3(-0.27, 0.81, 0.52), 34.0, -103.0*t + 1.9 + frame.ripple_phases.x, 0.16, position_dx, position_dy)
        + ripple_wave(vec3(0.58, -0.76, 0.29), 52.0, 157.0*t + 3.2 + frame.ripple_phases.y, 0.115, position_dx, position_dy)
        + ripple_wave(vec3(-0.81, -0.16, 0.56), 78.0, 191.0*t + 5.1 + frame.ripple_phases.z, 0.09, position_dx, position_dy)
        + ripple_wave(vec3(0.10, 0.58, -0.81), 114.0, -263.0*t + 0.8 + frame.ripple_phases.w, 0.073, position_dx, position_dy);
    slope -= calm_normal * dot(slope, calm_normal);
    vec3 perturbation = amount * slope;
    // No surviving ripple (e.g. at a distance): leave the original normal bit-for-bit alone.
    if (dot(perturbation, perturbation) <= 1e-10) {
        return calm_normal;
    }
    return safe_normalize(calm_normal - perturbation, calm_normal);
}
#endif

#ifdef TREE
// Leaf normals are spherical: they shade the crown as a volume and often face away from the
// camera or the light although the leaf itself is visible and lit.
const float LEAF_WRAP = 0.5;
const float LEAF_SPECULAR = 0.5;
// Keeps grazing Fresnel off the crown outline, where it would draw a bright halo.
const float LEAF_MIN_FACING = 0.35;

// Same units as direct_brdf. A squared wrap of 0.5 reflects exactly as much light as Lambert.
vec3 leaf_direct(
    vec3 light,
    vec3 normal,
    vec3 view,
    vec3 diffuse_color,
    vec3 specular
) {
    float normal_dot_light = dot(normal, light);
    float wrapped = clamp((normal_dot_light + LEAF_WRAP) / (1.0 + LEAF_WRAP), 0.0, 1.0);
    // Light passing through the leaf towards the camera picks up a more saturated colour.
    float through = clamp(-dot(view, safe_normalize(light + 0.3 * normal, light)), 0.0, 1.0);
    float brightest = max(max(diffuse_color.r, diffuse_color.g), max(diffuse_color.b, 1e-4));
    vec3 transmitted = diffuse_color * diffuse_color
        * (RVE_MATERIAL.tree_parameters.z * through * through * through / brightest);
    return diffuse_color * (wrapped * wrapped) + transmitted
        + specular * (LEAF_SPECULAR * max(normal_dot_light, 0.0) * PI);
}
#endif

vec3 direct_brdf(
    vec3 light,
    vec3 normal,
    vec3 view,
    vec3 f0,
    vec3 base_color,
    float metallic,
    float alpha,
    float normal_dot_view,
    vec3 coat_normal,
    vec3 ripple_normal,
    float coverage
) {
    vec3 half_vector = safe_normalize(view + light, normal);
    float normal_dot_light = max(dot(normal, light), 0.0);
    float normal_dot_half = max(dot(normal, half_vector), 0.0);
    vec3 fresnel = fresnel_schlick(max(dot(half_vector, view), 0.0), f0);
    float distribution = distribution_ggx(normal_dot_half, alpha);
    float visibility = visibility_smith_ggx_correlated(
        normal_dot_light,
        normal_dot_view,
        alpha
    );
    vec3 diffuse_color = (1.0 - metallic) * base_color;
    vec3 diffuse = (1.0 - fresnel) * diffuse_color / PI;
    vec3 specular = distribution * visibility * fresnel;
    vec3 substrate = (diffuse + specular) * normal_dot_light * PI;
#ifdef TREE
    if (RVE_MATERIAL.tree_parameters.x > 0.5) {
        substrate = leaf_direct(light, normal, view, diffuse_color, specular);
    }
#endif
#ifdef RVE_LIT_WATER_FILM
    if (coverage > 0.0) {
        float nl = max(dot(ripple_normal, light), 0.0);
        float nv = max(dot(ripple_normal, view), 0.0);
        float nh = max(dot(ripple_normal, half_vector), 0.0);
        float ca = FILM_ROUGHNESS * FILM_ROUGHNESS;
        float through = (1.0 - film_fresnel(dot(coat_normal, view)))
            * (1.0 - film_fresnel(dot(coat_normal, light)));
        float reflected_water = distribution_ggx(nh, ca)
            * visibility_smith_ggx_correlated(nl, nv, ca)
            * film_fresnel(dot(half_vector, view)) * nl * PI;
        return mix(substrate, through * substrate + vec3(reflected_water), coverage);
    }
#endif
    return substrate;
}

float range_attenuation(float distance_squared, float range) {
    float normalized_distance = sqrt(distance_squared) / range;
    float window = clamp(1.0 - pow(normalized_distance, 4.0), 0.0, 1.0);
    return window * window / max(distance_squared, 1e-4);
}

float spot_attenuation(
    vec3 light_ray,
    vec3 direction,
    float cos_inner_angle,
    float cos_outer_angle
) {
    float ray_cosine = dot(light_ray, direction);
    if (cos_inner_angle <= cos_outer_angle + 1e-6) {
        return ray_cosine >= cos_outer_angle ? 1.0 : 0.0;
    }
    return smoothstep(cos_outer_angle, cos_inner_angle, ray_cosine);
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

#ifdef BILLBOARD_TRANSITION
layout(location=15) flat in vec4 in_crown;
// Share of the light left after one crown radius of leaves is exp(-CROWN_DENSITY).
const float CROWN_DENSITY = 0.1;
// Light that the leaves of a crown take from each other where it falls along the surface.
const float LEAF_SHADE = 0.2;
struct Crown { vec3 center; vec3 extent; };
// The crown is an ellipsoid as high as the tree.
Crown billboard_crown() {
    CardType ty = card_types.values[card_push.type_id];
    float scale = in_crown.w / ty.shape.x;
    float half_height = ty.wind_shape.w > 0.0 ? 0.5 * scale / ty.wind_shape.w : in_crown.w;
    return Crown(in_crown.xyz + vec3(0.0, scale * ty.wind_shape.z + half_height, 0.0),
        vec3(in_crown.w, half_height, in_crown.w));
}
// Distance from a point to the edge of the crown or of one `size` times larger; zero outside.
float crown_exit(Crown crown, vec3 position, vec3 direction, float size) {
    vec3 from = (position - crown.center) / crown.extent;
    vec3 step = direction / crown.extent;
    float a = dot(step, step);
    float b = dot(from, step);
    float inside = b * b - a * (dot(from, from) - size * size);
    return inside > 0.0 ? max((sqrt(inside) - b) / a, 0.0) : 0.0;
}
// The planes of a billboard must not cast hard shadows on each other, so they read shadow maps
// where the ray to the light has left the whole tree: x is the way there. Other trees so close
// lose their shadow on it. Instead y is the light that the leaves let through to the surface
// shown by the picture, which bulges from the plane towards the viewer.
vec2 crown_shadow(vec3 to_light) {
    if (card_push.list_offset < FAR_RANGE) return vec2(0.0, 1.0);
    Crown crown = billboard_crown();
    vec3 view = normalize(-rve_camera_relative_position());
    vec3 surface = in_world_position + view * crown_exit(crown, in_world_position, view, 1.0);
    vec3 outward = normalize((surface - crown.center) / (crown.extent * crown.extent));
    float leaves = 1.0 - LEAF_SHADE * smoothstep(0.0, 0.25, 1.0 - dot(outward, to_light));
    return vec2(crown_exit(crown, in_world_position, to_light, 1.5),
        leaves * exp(-CROWN_DENSITY * crown_exit(crown, surface, to_light, 1.0) / in_crown.w));
}
#endif

float local_shadow_visibility(LocalLightData light, vec3 geometric_normal, vec3 to_light) {
    if (light.shadow_params.z == 0u || light.shadow_params.x >= uint(MAX_LOCAL_SHADOW_LAYERS)) {
        return 1.0;
    }
    uint layer = light.shadow_params.x;
    if (light.shadow_params.y == 1u) {
        layer += point_shadow_face_index(in_world_position - light.position_range.xyz);
    } else if (light.shadow_params.y != 2u) {
        return 1.0;
    }
    if (layer >= uint(MAX_LOCAL_SHADOW_LAYERS)) {
        return 1.0;
    }
#ifdef BILLBOARD_TRANSITION
    vec2 crown = crown_shadow(to_light);
    float light_distance = distance(in_world_position, light.position_range.xyz);
    vec4 shadow_clip = local_shadow_matrix_buffer.matrices[layer]
        * vec4(in_world_position + to_light * min(crown.x, 0.9 * light_distance), 1.0);
#else
    vec4 shadow_clip = local_shadow_matrix_buffer.matrices[layer]
        * vec4(in_world_position, 1.0);
#endif
    if (shadow_clip.w <= 0.0) {
        return 1.0;
    }
    vec3 shadow_ndc = shadow_clip.xyz / shadow_clip.w;
    if (any(lessThan(shadow_ndc.xy, vec2(-1.0)))
        || any(greaterThan(shadow_ndc.xy, vec2(1.0)))
        || shadow_ndc.z < 0.0 || shadow_ndc.z > 1.0) {
        return 1.0;
    }
    vec2 shadow_uv = vec2(0.5 + 0.5 * shadow_ndc.x, 0.5 - 0.5 * shadow_ndc.y);
    float bias = max(0.005 * (1.0 - max(dot(geometric_normal, to_light), 0.0)), 0.0005);
    float visibility = 0.0;
    for (int y = -1; y <= 1; ++y) {
        for (int x = -1; x <= 1; ++x) {
            vec2 offset = vec2(float(x), float(y)) / float(LOCAL_SHADOW_MAP_RESOLUTION);
            visibility += texture(
                sampler2DArrayShadow(local_shadow_map, shadow_sampler),
                vec4(shadow_uv + offset, float(layer), shadow_ndc.z - bias)
            );
        }
    }
#ifdef BILLBOARD_TRANSITION
    visibility *= crown.y;
#endif
    return visibility / 9.0;
}

vec3 lod_color(uint level) {
    switch (level % 7u) {
        case 0u: return vec3(0.95, 0.28, 0.2);
        case 1u: return vec3(0.95, 0.58, 0.18);
        case 2u: return vec3(0.86, 0.82, 0.18);
        case 3u: return vec3(0.22, 0.78, 0.3);
        case 4u: return vec3(0.16, 0.72, 0.9);
        case 5u: return vec3(0.32, 0.38, 0.95);
        default: return vec3(0.86, 0.26, 0.86);
    }
}

vec3 cascade_color(int index) {
    if (index == 0) return vec3(1.0, 0.25, 0.15);
    if (index == 1) return vec3(0.2, 0.85, 0.3);
    if (index == 2) return vec3(0.2, 0.4, 1.0);
    return vec3(1.0, 0.82, 0.18);
}

#ifdef RIBBON
// A tight turn folds the ribbon over and flips the winding, so the side is taken from the normal.
bool rve_front_facing() {
    bool orthographic = all(equal(vec3(frame.view_projection[0].w,
        frame.view_projection[1].w, frame.view_projection[2].w), vec3(0.0)));
    vec3 view = orthographic
        ? vec3(frame.view[0].z, frame.view[1].z, frame.view[2].z)
        : -rve_camera_relative_position();
    return dot(view, in_normal) >= 0.0;
}
#define RVE_FRONT_FACING rve_front_facing()
#else
#define RVE_FRONT_FACING gl_FrontFacing
#endif

bool rve_tangent_basis(vec3 geometric_normal, out vec3 tangent, out vec3 bitangent) {
    // Производные считаются безусловно до любых ветвлений: dFdx/dFdy требуют uniform control flow.
    vec3 dp1 = dFdx(in_world_position);
    vec3 dp2 = dFdy(in_world_position);
    vec2 duv1 = dFdx(in_uv);
    vec2 duv2 = dFdy(in_uv);
    tangent = vec3(0.0);
    bitangent = vec3(0.0);
    bool valid_basis = false;
    // Вершинный базис: T — tangent без нормальной компоненты, B = cross(N, T) * sign(w) (ортогонален T).
    // Sentinel [0,0,0,0] и дробный w (шов или вырожденный экземпляр) дают запасной путь.
    if (!any(isnan(in_tangent)) && !any(isinf(in_tangent)) && abs(in_tangent.w) > 0.99) {
        vec3 projected_tangent = in_tangent.xyz
            - geometric_normal * dot(in_tangent.xyz, geometric_normal);
        float projected_length = length(projected_tangent);
        if (projected_length > 1e-6) {
            tangent = projected_tangent / projected_length;
            bitangent = cross(geometric_normal, tangent) * sign(in_tangent.w);
            valid_basis = true;
        }
    }
    // Запасной путь без tangent: базис по производным UV в экранных соседях, как раньше.
    float determinant = duv1.x * duv2.y - duv1.y * duv2.x;
    bool derivative_basis = !valid_basis && !isnan(determinant) && !isinf(determinant)
        && abs(determinant) > 1e-8;
    if (derivative_basis && !any(isnan(dp1)) && !any(isinf(dp1))
        && !any(isnan(dp2)) && !any(isinf(dp2))) {
        vec3 raw_tangent = (dp1 * duv2.y - dp2 * duv1.y) / determinant;
        vec3 raw_bitangent = -(dp2 * duv1.x - dp1 * duv2.x) / determinant;
        raw_tangent -= geometric_normal * dot(raw_tangent, geometric_normal);
        raw_bitangent -= geometric_normal * dot(raw_bitangent, geometric_normal);
        float tangent_length = dot(raw_tangent, raw_tangent);
        float bitangent_length = dot(raw_bitangent, raw_bitangent);
        valid_basis = !any(isnan(raw_tangent)) && !any(isinf(raw_tangent))
            && !any(isnan(raw_bitangent)) && !any(isinf(raw_bitangent))
            && !isnan(tangent_length) && !isinf(tangent_length)
            && !isnan(bitangent_length) && !isinf(bitangent_length)
            && tangent_length > 1e-20 && bitangent_length > 1e-20;
        if (valid_basis) {
            tangent = safe_normalize(raw_tangent, geometric_normal);
            bitangent = safe_normalize(raw_bitangent, geometric_normal);
        }
    }
    return valid_basis;
}

vec3 rve_perturb_normal(vec3 tangent_normal) {
    vec3 geometric_normal = safe_normalize(in_normal, vec3(0.0, 0.0, 1.0));
    vec3 tangent, bitangent;
    vec3 normal = geometric_normal;
    if (rve_tangent_basis(geometric_normal, tangent, bitangent)) {
        tangent_normal = safe_normalize(tangent_normal, vec3(0.0, 0.0, 1.0));
        normal = safe_normalize(
            tangent * tangent_normal.x + bitangent * tangent_normal.y
                + geometric_normal * tangent_normal.z,
            geometric_normal
        );
    }
    if (!RVE_FRONT_FACING) {
        normal = -normal;
    }
    return normal;
}

#ifdef TERRAIN
const uint TERRAIN_PERIOD = 256u;
const float TERRAIN_JITTER = 0.45;
const float TERRAIN_BAND = 0.2;
const float TERRAIN_PI = 3.14159265358979323846;

struct TerrainLayerSurface {
    vec4 albedo;
    vec3 normal;
    float height;
};

uint terrain_pcg_hash(uint value) {
    value = value * 747796405u + 2891336453u;
    uint shift = (value >> 28u) + 4u;
    uint word = ((value >> shift) ^ value) * 277803737u;
    return (word >> 22u) ^ word;
}

float terrain_cell_random(ivec2 cell, uint layer, int projection, uint lane) {
    uint projection_hash = projection == 0 ? 0x51ed270bu
        : (projection == 1 ? 0x68bc21ebu : 0x02e5be93u);
    uint hash = (uint(cell.x) & 255u) * 0x9e3779b9u
        ^ (uint(cell.y) & 255u) * 0x85ebca6bu
        ^ layer * 0xc2b2ae35u
        ^ projection_hash
        ^ lane * 0x27d4eb2du;
    hash = terrain_pcg_hash(hash);
    return float(hash >> 8u) * (1.0 / 16777216.0);
}

int terrain_mod_period(int value) {
    int remainder = value % int(TERRAIN_PERIOD);
    return remainder < 0 ? remainder + int(TERRAIN_PERIOD) : remainder;
}

mat2 terrain_cell_rotation(
    ivec2 hash_cell,
    uint layer,
    int projection,
    uint variation
) {
    if (variation == 0u || variation == 1u) {
        return mat2(1.0);
    }
    if (variation == 2u) {
        uint quarter_turn = uint(terrain_cell_random(hash_cell, layer, projection, 4u) * 4.0);
        if (quarter_turn == 1u) return mat2(0.0, 1.0, -1.0, 0.0);
        if (quarter_turn == 2u) return mat2(-1.0, 0.0, 0.0, -1.0);
        if (quarter_turn == 3u) return mat2(0.0, -1.0, 1.0, 0.0);
        return mat2(1.0);
    }
    float angle = terrain_cell_random(hash_cell, layer, projection, 4u) * (2.0 * TERRAIN_PI);
    float cosine = cos(angle);
    float sine = sin(angle);
    return mat2(cosine, sine, -sine, cosine);
}

vec2 terrain_project(vec3 position, vec3 normal, int projection) {
    if (projection == 0) {
        return vec2(position.x * (normal.z < 0.0 ? 1.0 : -1.0), position.y);
    }
    if (projection == 1) {
        return vec2(position.z * (normal.x < 0.0 ? -1.0 : 1.0), position.y);
    }
    return vec2(position.x * (normal.y < 0.0 ? -1.0 : 1.0), position.z);
}

vec3 terrain_project_normal(vec3 sampled_normal, vec3 geometric_normal, int projection) {
    if (projection == 0) {
        float x_sign = geometric_normal.z < 0.0 ? 1.0 : -1.0;
        float z_sign = geometric_normal.z < 0.0 ? -1.0 : 1.0;
        return vec3(sampled_normal.x * x_sign, sampled_normal.y, sampled_normal.z * z_sign);
    }
    if (projection == 1) {
        float x_sign = geometric_normal.x < 0.0 ? -1.0 : 1.0;
        return vec3(sampled_normal.z * x_sign, sampled_normal.y, sampled_normal.x * x_sign);
    }
    float y_sign = geometric_normal.y < 0.0 ? -1.0 : 1.0;
    return vec3(sampled_normal.x * y_sign, sampled_normal.z * y_sign, sampled_normal.y);
}

vec3 terrain_unproject_normal(vec3 world_normal, vec3 geometric_normal, int projection) {
    if (projection == 0) {
        float x_sign = geometric_normal.z < 0.0 ? 1.0 : -1.0;
        float z_sign = geometric_normal.z < 0.0 ? -1.0 : 1.0;
        return vec3(world_normal.x * x_sign, world_normal.y, world_normal.z * z_sign);
    }
    if (projection == 1) {
        float x_sign = geometric_normal.x < 0.0 ? -1.0 : 1.0;
        return vec3(world_normal.z * x_sign, world_normal.y, world_normal.x * x_sign);
    }
    float y_sign = geometric_normal.y < 0.0 ? -1.0 : 1.0;
    return vec3(world_normal.x * y_sign, world_normal.z, world_normal.y * y_sign);
}

vec3 terrain_normalize3(vec3 value) {
    float magnitude = sqrt(dot(value, value));
    if (isnan(magnitude) || isinf(magnitude) || magnitude <= 1.1920929e-7) {
        return vec3(0.0, 0.0, 1.0);
    }
    return value / magnitude;
}

vec3 terrain_whiteout_blend_normals(vec3 base, vec3 detail) {
    return terrain_normalize3(vec3(base.xy + detail.xy, base.z * detail.z));
}

vec3 terrain_triplanar_weights(vec3 normal) {
    vec3 weights = vec3(pow(abs(normal.z), 4.0), pow(abs(normal.x), 4.0), pow(abs(normal.y), 4.0));
    float side = 1.0 - smoothstep(
        terrain_layer_params.terrain_params.y - 0.1,
        terrain_layer_params.terrain_params.y,
        normal.y
    );
    weights.xy *= side;
    float total = weights.x + weights.y + weights.z;
    if (total <= 1e-20 || isnan(total) || isinf(total)) return vec3(0.0, 0.0, 1.0);
    return weights / total;
}

TerrainLayerSurface terrain_layer_projection(
    uint layer,
    vec3 geometric_normal,
    vec3 local_position,
    vec3 local_dx,
    vec3 local_dy,
    int projection,
    float projection_weight,
    uint chunk_slot,
    int palette_slot
) {
    TerrainLayerSurface result;
    result.albedo = vec4(0.0);
    result.normal = vec3(0.0);
    result.height = 0.0;
    if (projection_weight <= 0.0) return result;

    TerrainLayerGpu layer_data = terrain_layer_params.terrain_layers[layer];
    ivec2 axes = projection == 0 ? ivec2(0, 1)
        : (projection == 1 ? ivec2(2, 1) : ivec2(0, 2));
    vec4 tile_fraction = terrain_chunk_table.chunks[chunk_slot].tile_fraction[palette_slot];
    vec2 origin_fraction = vec2(tile_fraction[axes.x], tile_fraction[axes.y]);
    ivec3 origin_cell = terrain_chunk_table.chunks[chunk_slot].tile_cell_origin[palette_slot].xyz;
    vec2 projected = terrain_project(local_position, geometric_normal, projection);
    vec2 projected_dx = terrain_project(local_dx, geometric_normal, projection);
    vec2 projected_dy = terrain_project(local_dy, geometric_normal, projection);
    float projection_sign = projection == 0
        ? (geometric_normal.z < 0.0 ? 1.0 : -1.0)
        : (projection == 1
            ? (geometric_normal.x < 0.0 ? -1.0 : 1.0)
            : (geometric_normal.y < 0.0 ? -1.0 : 1.0));
    vec2 coordinate = vec2(
        origin_fraction.x * projection_sign + projected.x / layer_data.tiling,
        origin_fraction.y + projected.y / layer_data.tiling
    );
    ivec2 origin_hash = ivec2(
        terrain_mod_period(origin_cell[axes.x] * int(projection_sign)),
        terrain_mod_period(origin_cell[axes.y])
    );
    bool plain_sampling = layer_data.variation == 0u
        || (terrain_layer_params.terrain_params.w > 0.5 && projection != 2);
    if (plain_sampling) {
        vec2 gradient_x = projected_dx / layer_data.tiling;
        vec2 gradient_y = projected_dy / layer_data.tiling;
        vec3 array_uv = vec3(coordinate, float(layer));
        result.albedo = textureGrad(
            sampler2DArray(terrain_layer_albedo, terrain_material_sampler),
            array_uv, gradient_x, gradient_y
        );
        vec3 sampled_normal = textureGrad(
            sampler2DArray(terrain_layer_normals, terrain_material_sampler),
            array_uv, gradient_x, gradient_y
        ).xyz * 2.0 - 1.0;
        // A negative layer count marks XY-only normals, including decoded BC5.
        if (terrain_layer_params.terrain_params.z < 0.0) {
            sampled_normal.z = sqrt(max(0.0, 1.0 - dot(sampled_normal.xy, sampled_normal.xy)));
        }
        vec3 base_normal = terrain_unproject_normal(
            geometric_normal, geometric_normal, projection
        );
        sampled_normal = terrain_whiteout_blend_normals(
            base_normal, terrain_normalize3(sampled_normal)
        );
        result.normal = terrain_project_normal(
            sampled_normal, geometric_normal, projection
        );
        result.height = layer_data.has_height != 0u
            ? textureGrad(
                sampler2DArray(terrain_layer_heights, terrain_material_sampler),
                array_uv, gradient_x, gradient_y
            ).r
            : 0.5;
        return result;
    }
    vec2 base = floor(coordinate);
    vec2 fraction = coordinate - base;
    ivec2 base_cell = ivec2(base);
    vec2 points[9];
    vec2 offsets[9];
    mat2 rotations[9];
    float distances[9];
    float cell_weights[9];
    float minimum_distance = 3.402823e38;
    int candidate = 0;
    for (int z = -1; z <= 1; ++z) {
        for (int x = -1; x <= 1; ++x) {
            ivec2 local_cell = base_cell + ivec2(x, z);
            ivec2 hash_cell = ivec2(
                terrain_mod_period(origin_hash.x + local_cell.x),
                terrain_mod_period(origin_hash.y + local_cell.y)
            );
            vec2 point = vec2(local_cell) + vec2(0.5)
                + (vec2(terrain_cell_random(hash_cell, layer, projection, 0u),
                        terrain_cell_random(hash_cell, layer, projection, 1u)) - vec2(0.5))
                    * TERRAIN_JITTER;
            vec2 offset = vec2(terrain_cell_random(hash_cell, layer, projection, 2u),
                terrain_cell_random(hash_cell, layer, projection, 3u));
            rotations[candidate] = terrain_cell_rotation(hash_cell, layer, projection, layer_data.variation);
            points[candidate] = point;
            offsets[candidate] = offset;
            vec2 delta = coordinate - point;
            distances[candidate] = sqrt(delta.x * delta.x + delta.y * delta.y);
            minimum_distance = min(minimum_distance, distances[candidate]);
            candidate += 1;
        }
    }
    float total_weight = 0.0;
    for (int index = 0; index < 9; ++index) {
        float delta = distances[index] - minimum_distance;
        cell_weights[index] = 1.0 - smoothstep(0.0, TERRAIN_BAND, delta);
        total_weight += cell_weights[index];
    }
    if (total_weight > 0.0) {
        for (int index = 0; index < 9; ++index) cell_weights[index] /= total_weight;
    }

    vec4 mean = layer_data.mean_albedo;
    vec4 albedo_deviation = vec4(0.0);
    float squared_weight_sum = 0.0;
    vec3 normal_sum = vec3(0.0);
    float height_sum = 0.0;
    vec2 uv_gradient_x[9];
    vec2 uv_gradient_y[9];
    for (int index = 0; index < 9; ++index) {
        if (cell_weights[index] > 0.0) {
            uv_gradient_x[index] = rotations[index] * (projected_dx / layer_data.tiling);
            uv_gradient_y[index] = rotations[index] * (projected_dy / layer_data.tiling);
            vec2 uv = rotations[index] * (coordinate - points[index]) + offsets[index];
            vec3 array_uv = vec3(uv, float(layer));
            vec4 sampled_albedo = textureGrad(
                sampler2DArray(terrain_layer_albedo, terrain_material_sampler),
                array_uv, uv_gradient_x[index], uv_gradient_y[index]
            );
            albedo_deviation += (sampled_albedo - mean) * cell_weights[index];
            squared_weight_sum += cell_weights[index] * cell_weights[index];
            vec3 sampled_normal = textureGrad(
                sampler2DArray(terrain_layer_normals, terrain_material_sampler),
                array_uv, uv_gradient_x[index], uv_gradient_y[index]
            ).xyz * 2.0 - 1.0;
            // A negative layer count marks XY-only normals, including decoded BC5.
            if (terrain_layer_params.terrain_params.z < 0.0) {
                sampled_normal.z = sqrt(max(0.0, 1.0 - dot(sampled_normal.xy, sampled_normal.xy)));
            }
            sampled_normal.xy = transpose(rotations[index]) * sampled_normal.xy;
            vec3 base_normal = terrain_unproject_normal(
                geometric_normal, geometric_normal, projection
            );
            sampled_normal = terrain_whiteout_blend_normals(
                base_normal, terrain_normalize3(sampled_normal)
            );
            vec3 world_normal = terrain_project_normal(
                sampled_normal, geometric_normal, projection
            );
            normal_sum += world_normal * cell_weights[index];
            float sampled_height = layer_data.has_height != 0u
                ? textureGrad(
                    sampler2DArray(terrain_layer_heights, terrain_material_sampler),
                    array_uv, uv_gradient_x[index], uv_gradient_y[index]
                ).r
                : 0.5;
            height_sum += sampled_height * cell_weights[index];
        } else {
            uv_gradient_x[index] = projected_dx / layer_data.tiling;
            uv_gradient_y[index] = projected_dy / layer_data.tiling;
        }
    }
    float variance_norm = sqrt(squared_weight_sum);
    result.albedo = variance_norm > 1e-20
        ? clamp(mean + albedo_deviation / variance_norm, vec4(0.0), vec4(1.0))
        : mean;
    result.normal = terrain_normalize3(normal_sum);
    result.height = height_sum;
    return result;
}

// Channel 0 is geometric XZ, 1 is weights 0..3 or baked sRGB/roughness,
// 2 is weights 4..7. Every fetch stays in this source's own image layer.
vec4 terrain_node(bool far_grid, int channel, ivec3 p) {
    if (far_grid) {
        if (channel == 0) return texelFetch(sampler2DArray(terrain_far_normals, terrain_chunk_sampler), p, 0);
        if (channel == 1) return texelFetch(sampler2DArray(terrain_far_weights_0, terrain_chunk_sampler), p, 0);
        return texelFetch(sampler2DArray(terrain_far_weights_1, terrain_chunk_sampler), p, 0);
    }
    if (channel == 0) return texelFetch(sampler2DArray(terrain_chunk_normals, terrain_chunk_sampler), p, 0);
    if (channel == 1) return texelFetch(sampler2DArray(terrain_chunk_weights_0, terrain_chunk_sampler), p, 0);
    return texelFetch(sampler2DArray(terrain_chunk_weights_1, terrain_chunk_sampler), p, 0);
}

vec4 terrain_bilinear(bool far_grid, int channel, vec2 pos, int layer, int stride) {
    vec2 grid = pos / float(stride);
    ivec2 lo = ivec2(floor(grid)) * stride;
    // At an exact edge ceil == floor, so no lookup crosses into a hole.
    ivec2 hi = ivec2(ceil(grid)) * stride;
    vec2 f = fract(grid);
    return mix(
        mix(terrain_node(far_grid, channel, ivec3(lo, layer)),
            terrain_node(far_grid, channel, ivec3(hi.x, lo.y, layer)), f.x),
        mix(terrain_node(far_grid, channel, ivec3(lo.x, hi.y, layer)),
            terrain_node(far_grid, channel, ivec3(hi, layer)), f.x), f.y);
}

vec4 terrain_input(bool far_grid, int channel, vec2 pos, int layer, float b) {
    if (b >= 1.0) return terrain_bilinear(far_grid, channel, pos, layer, far_grid ? 2 : 4);
    vec4 fine = terrain_bilinear(far_grid, channel, pos, layer, 1);
    if (b <= 0.0) return fine;
    vec4 coarse = terrain_bilinear(far_grid, channel, pos, layer, far_grid ? 2 : 4);
    return mix(fine, coarse, b);
}

// The edge bit can come from just one occupied chunk. At an untouched
// endpoint its influence must vanish on the seam with an equal-level tile.
float terrain_edge_contact(uint mask, uint first, uint last, float across, vec2 along, float width) {
    float margin = width;
    if ((mask & first) == 0u) margin = min(margin, along.x);
    if ((mask & last) == 0u) margin = min(margin, along.y);
    return (1.0 - smoothstep(0.0, width, across)) * smoothstep(0.0, width, margin);
}

float terrain_contact(uint mask, vec2 pos, float side, float width) {
    if ((mask & 255u) == 0u) return 0.0;
    vec2 end = vec2(side) - pos;
    float edge = 0.0;
    if ((mask & 1u) != 0u) edge = max(edge, terrain_edge_contact(mask, 16u, 64u, pos.x, vec2(pos.y, end.y), width));
    if ((mask & 2u) != 0u) edge = max(edge, terrain_edge_contact(mask, 32u, 128u, end.x, vec2(pos.y, end.y), width));
    if ((mask & 4u) != 0u) edge = max(edge, terrain_edge_contact(mask, 16u, 32u, pos.y, vec2(pos.x, end.x), width));
    if ((mask & 8u) != 0u) edge = max(edge, terrain_edge_contact(mask, 64u, 128u, end.y, vec2(pos.x, end.x), width));
    // A real corner contact is radial, even on the tile touching only diagonally.
    float d = width;
    if ((mask & 16u) != 0u) d = min(d, length(pos));
    if ((mask & 32u) != 0u) d = min(d, length(vec2(end.x, pos.y)));
    if ((mask & 64u) != 0u) d = min(d, length(vec2(pos.x, end.y)));
    if ((mask & 128u) != 0u) d = min(d, length(end));
    return max(edge, 1.0 - smoothstep(0.0, width, d));
}

Surface terrain_surface() {
    // Keep derivatives uniform: every terrain texture is sampled with textureGrad below.
    vec3 local_dx = dFdx(in_terrain_local_position);
    vec3 local_dy = dFdy(in_terrain_local_position);
    uint chunk_slot = in_terrain_chunk_slot;
    int source = terrain_chunk_table.chunks[chunk_slot].far;
    bool hierarchy = (in_terrain_lod & 0x80000000u) != 0u;
    bool far_chunk = source != 0;
    // Texels are chunk vertices: 257 with a step of one cell or 65 with a step of four.
    float vertex_spacing = terrain_push.origin_cell_size.w * (far_chunk ? 4.0 : 1.0);
    float vertex_count = far_chunk ? 65.0 : 257.0;
    vec2 weight_position = in_terrain_local_position.xz / vertex_spacing;
    vec2 weight_uv = (weight_position + vec2(0.5)) / vertex_count;
    vec3 chunk_uv = vec3(weight_uv, float(terrain_chunk_table.chunks[chunk_slot].layer));
    // The arrays have one mip level, so the explicit level equals gradient sampling.
    vec2 encoded_normal;
    vec4 first_weights;
    vec4 second_weights;
    float contact = 0.0;
    if (hierarchy) {
        float chunks = float(1 << max(source - 1, 0));
        float side = vertex_count - 1.0;
        vec2 pos = clamp(weight_position / chunks, vec2(0.0), vec2(side));
        // A missing corner chunk must isolate the next live interval, also at L3.
        float width = far_chunk ? min(16.0, side / chunks) : 32.0;
        contact = terrain_contact(in_terrain_lod >> 9u, pos, side, width);
        int layer = int(terrain_chunk_table.chunks[chunk_slot].layer);
        encoded_normal = terrain_input(far_chunk, 0, pos, layer, contact).rg;
        first_weights = terrain_input(far_chunk, 1, pos, layer, contact);
        second_weights = vec4(0.0);
        if (source <= 1) second_weights = terrain_input(far_chunk, 2, pos, layer, contact);
    } else if (far_chunk) {
        encoded_normal = textureLod(
            sampler2DArray(terrain_far_normals, terrain_chunk_sampler), chunk_uv, 0.0
        ).rg;
        first_weights = textureLod(
            sampler2DArray(terrain_far_weights_0, terrain_chunk_sampler), chunk_uv, 0.0
        );
        second_weights = textureLod(
            sampler2DArray(terrain_far_weights_1, terrain_chunk_sampler), chunk_uv, 0.0
        );
    } else {
        encoded_normal = textureLod(
            sampler2DArray(terrain_chunk_normals, terrain_chunk_sampler), chunk_uv, 0.0
        ).rg;
        vec2 weight_dx = local_dx.xz / vertex_spacing / vertex_count;
        vec2 weight_dy = local_dy.xz / vertex_spacing / vertex_count;
        first_weights = textureGrad(
            sampler2DArray(terrain_chunk_weights_0, terrain_chunk_sampler),
            chunk_uv, weight_dx, weight_dy
        );
        second_weights = textureGrad(
            sampler2DArray(terrain_chunk_weights_1, terrain_chunk_sampler),
            chunk_uv, weight_dx, weight_dy
        );
    }
    float normal_y = sqrt(max(1.0 - dot(encoded_normal, encoded_normal), 0.0));
    vec3 geometric_normal = safe_normalize(
        vec3(encoded_normal.x, normal_y, encoded_normal.y),
        vec3(0.0, 1.0, 0.0)
    );
    Surface result;
    result.uv = in_uv;
    result.position = in_world_position + frame.view_origin.xyz;
    result.opacity = 1.0;
    result.geometric_normal = geometric_normal;
    result.normal = geometric_normal;
    result.metallic = 0.0;
    result.occlusion = 1.0;
    result.emissive = vec3(0.0);
    if (source > 1) {
        result.albedo = first_weights.rgb;
        result.roughness = first_weights.a;
        return result;
    }
    float weights[8] = float[8](
        first_weights.r, first_weights.g, first_weights.b, first_weights.a,
        second_weights.r, second_weights.g, second_weights.b, second_weights.a
    );
    uint layers[8];
    uint palette_slots[8];
    float ordered_weights[8];
    int count = 0;
    for (int slot = 0; slot < 8; ++slot) {
        uint layer = terrain_chunk_table.chunks[chunk_slot].palette[slot];
        if (layer == 0xffffffffu || weights[slot] <= 0.0) continue;
        int insertion = count;
        while (insertion > 0 && (
            weights[slot] > ordered_weights[insertion - 1]
            || (weights[slot] == ordered_weights[insertion - 1]
                && layer < layers[insertion - 1])
        )) {
            layers[insertion] = layers[insertion - 1];
            palette_slots[insertion] = palette_slots[insertion - 1];
            ordered_weights[insertion] = ordered_weights[insertion - 1];
            insertion -= 1;
        }
        layers[insertion] = layer;
        palette_slots[insertion] = uint(slot);
        ordered_weights[insertion] = weights[slot];
        count += 1;
    }
    vec4 mean = vec4(0.0);
    float simplified = 0.0;
    if (hierarchy) {
        for (int i = 0; i < count; ++i) {
            TerrainLayerGpu material = terrain_layer_params.terrain_layers[layers[i]];
            mean += vec4(material.mean_albedo.rgb, material.roughness) * ordered_weights[i];
        }
        float d = length(vec3(in_world_position.xz - frame.local_light_params.yw, terrain_push.height_lod_camera_shadow.z));
        float base = terrain_push.height_lod_camera_shadow.y;
        simplified = max(smoothstep(4.0 * base, 8.0 * base, d), far_chunk ? contact : 0.0);
        if (simplified >= 1.0) {
            result.albedo = mean.rgb;
            result.roughness = mean.a;
            return result;
        }
    }
    uint selected_layers[4];
    uint selected_palette_slots[4];
    float selected_weights[4];
    float fifth_weight = count > 4 ? ordered_weights[4] : 0.0;
    float selected_sum = 0.0;
    for (int index = 0; index < 4; ++index) {
        selected_layers[index] = index < count ? layers[index] : 0xffffffffu;
        selected_palette_slots[index] = index < count ? palette_slots[index] : 0u;
        selected_weights[index] = index < count
            ? max(ordered_weights[index] - fifth_weight, 0.0) : 0.0;
        selected_sum += selected_weights[index];
    }
    if (selected_sum <= 1e-20) {
        selected_sum = 0.0;
        for (int index = 0; index < 4; ++index) {
            selected_weights[index] = index < count ? ordered_weights[index] : 0.0;
            selected_sum += selected_weights[index];
        }
    }
    for (int index = 0; index < 4; ++index) selected_weights[index] /= max(selected_sum, 1e-20);

    vec3 projection_weights = terrain_triplanar_weights(geometric_normal);
    vec4 layer_albedo[4];
    vec3 layer_normal[4];
    float layer_height[4];
    float layer_roughness[4];
    for (int index = 0; index < 4; ++index) {
        if (selected_layers[index] == 0xffffffffu || selected_weights[index] <= 0.0) {
            layer_albedo[index] = vec4(0.0);
            layer_normal[index] = geometric_normal;
            layer_height[index] = 0.5;
            layer_roughness[index] = 0.5;
            continue;
        }
        uint layer = selected_layers[index];
        int palette_slot = int(selected_palette_slots[index]);
        TerrainLayerSurface xy = terrain_layer_projection(layer, geometric_normal, in_terrain_local_position, local_dx, local_dy, 0, projection_weights.x, chunk_slot, palette_slot);
        TerrainLayerSurface yz = terrain_layer_projection(layer, geometric_normal, in_terrain_local_position, local_dx, local_dy, 1, projection_weights.y, chunk_slot, palette_slot);
        TerrainLayerSurface xz = terrain_layer_projection(layer, geometric_normal, in_terrain_local_position, local_dx, local_dy, 2, projection_weights.z, chunk_slot, palette_slot);
        layer_albedo[index] = xy.albedo * projection_weights.x
            + yz.albedo * projection_weights.y + xz.albedo * projection_weights.z;
        layer_normal[index] = terrain_normalize3(xy.normal * projection_weights.x
            + yz.normal * projection_weights.y + xz.normal * projection_weights.z);
        layer_height[index] = xy.height * projection_weights.x
            + yz.height * projection_weights.y + xz.height * projection_weights.z;
        layer_roughness[index] = terrain_layer_params.terrain_layers[layer].roughness;
    }
    float scores[4];
    float maximum_score = 0.0;
    for (int index = 0; index < 4; ++index) {
        scores[index] = selected_weights[index] * (1.0 + layer_height[index]);
        maximum_score = max(maximum_score, scores[index]);
    }
    float threshold = maximum_score - terrain_layer_params.terrain_params.x;
    float final_weights[4];
    float final_sum = 0.0;
    for (int index = 0; index < 4; ++index) {
        final_weights[index] = selected_weights[index] * max(scores[index] - threshold, 0.0);
        final_sum += final_weights[index];
    }
    vec3 albedo = vec3(0.0);
    vec3 normal = vec3(0.0);
    float roughness = 0.0;
    for (int index = 0; index < 4; ++index) {
        final_weights[index] /= max(final_sum, 1e-20);
        albedo += layer_albedo[index].rgb * final_weights[index];
        normal += layer_normal[index] * final_weights[index];
        roughness += layer_roughness[index] * final_weights[index];
    }
    result.albedo = mix(albedo, mean.rgb, simplified);
    result.normal = terrain_normalize3(normal);
    if (simplified > 0.0) result.normal = terrain_normalize3(mix(result.normal, geometric_normal, simplified));
    result.roughness = mix(roughness, mean.a, simplified);
    return result;
}
#endif

#ifndef TERRAIN
#ifndef CUSTOM_SURFACE
// Top-down texture UVs: the normal-map bitangent points toward increasing FBX V,
// i.e. decreasing sampled V. Heights use R=1 at the original surface, R=0 at the bottom.
vec2 rve_parallax_uv(vec2 grad_x, vec2 grad_y) {
    vec3 n = safe_normalize(in_normal, vec3(0.0, 0.0, 1.0));
    vec3 t, b;
    bool valid = rve_tangent_basis(n, t, b);
    float area = abs(grad_x.x * grad_y.y - grad_x.y * grad_y.x);
    if (!valid || area <= 1e-6 * length(grad_x) * length(grad_y)) return in_uv;

    // In an orthographic projection clip.w is constant; use the direction towards
    // the camera instead of rays converging on its position.
    bool orthographic = all(equal(vec3(frame.view_projection[0].w,
        frame.view_projection[1].w, frame.view_projection[2].w), vec3(0.0)));
    vec3 view = orthographic
        ? vec3(frame.view[0].z, frame.view[1].z, frame.view[2].z)
        : safe_normalize(-rve_camera_relative_position(), n);
    float facing = min(abs(dot(view, n)), 1.0);
    vec2 travel = vec2(dot(view, t), -dot(view, b))
        * (RVE_MATERIAL.emissive.w * smoothstep(0.0, 0.12, facing) / max(facing, 0.20));
    if (dot(travel, travel) < 1e-14) return in_uv;

    int layers = int(mix(32.0, 8.0, facing));
    float layer_step = 1.0 / float(layers);
    float height_tiling = rve_texture_scale(7);
    vec2 height_grad_x = grad_x * height_tiling, height_grad_y = grad_y * height_tiling;
    float prev_gap = RVE_SAMPLE_GRAD(RVE_USER_TEXTURE7,
        in_uv * height_tiling, height_grad_x, height_grad_y).r - 1.0;
    if (prev_gap >= 0.0) return in_uv;
    // First ray/height crossing: refine between the last two layers. Explicit
    // gradients keep mip selection valid even when neighbouring rays exit early.
    for (int i = 1; i <= layers; ++i) {
        float depth = min(float(i) * layer_step, 1.0);
        vec2 uv = in_uv - travel * depth;
        float gap = depth - (1.0 - RVE_SAMPLE_GRAD(RVE_USER_TEXTURE7,
            uv * height_tiling, height_grad_x, height_grad_y).r);
        if (gap >= 0.0) {
            float weight = clamp(-prev_gap / max(gap - prev_gap, 1e-8), 0.0, 1.0);
            return in_uv - travel * ((float(i - 1) + weight) * layer_step);
        }
        prev_gap = gap;
    }
    return in_uv - travel;
}
#endif

vec4 rve_lit_sample(RVE_TEXTURE map, vec2 uv, vec2 grad_x, vec2 grad_y, int slot) {
#ifndef CUSTOM_SURFACE
    float tiling = rve_texture_scale(slot);
    uv *= tiling;
    if (RVE_MATERIAL.emissive.w > 0.0) {
        return RVE_SAMPLE_GRAD(map, uv, grad_x * tiling, grad_y * tiling);
    }
#endif
    // Keep the old implicit-LOD path for legacy materials and user surface shaders.
    return RVE_SAMPLE(map, uv, frame.render_params.z);
}
#ifndef CUSTOM_SURFACE
// Shared with height-aware shading effects: sample the same displaced UV at the
// height texture's frequency, including when parallax itself is switched off.
vec4 rve_lit_sample(RVE_TEXTURE height_map, vec2 uv, vec2 grad_x, vec2 grad_y) {
    return rve_lit_sample(height_map, uv, grad_x, grad_y, 7);
}
#endif
#endif

#ifdef TREE
// Nearest-texel albedo without a second sampler: UV snaps to the texel centre, and the mip level
// comes from the smooth UV. An explicit level also avoids anisotropic blending of neighbours.
vec4 tree_base_sample(vec2 uv, vec2 grad_x, vec2 grad_y) {
    if (RVE_MATERIAL.tree_parameters.y < 0.5) {
        return rve_lit_sample(RVE_BASE_COLOR_TEXTURE, uv, grad_x, grad_y, 0);
    }
    float tiling = rve_texture_scale(0);
    vec2 size = RVE_TEXTURE_SIZE(RVE_BASE_COLOR_TEXTURE);
    vec2 texel_x = dFdx(in_uv) * tiling * size;
    vec2 texel_y = dFdy(in_uv) * tiling * size;
    float footprint = max(max(dot(texel_x, texel_x), dot(texel_y, texel_y)), 1e-12);
    float level = max(0.5 * log2(footprint) + frame.render_params.z, 0.0);
    vec2 snapped = (floor(uv * tiling * size) + vec2(0.5)) / size;
    return RVE_SAMPLE_LOD(RVE_BASE_COLOR_TEXTURE, snapped, level);
}
#endif

Surface rve_default_surface() {
#ifdef TERRAIN
    return terrain_surface();
#else
    vec2 uv = in_uv;
    vec2 grad_x = vec2(0.0), grad_y = vec2(0.0);
#ifndef CUSTOM_SURFACE
    if (RVE_MATERIAL.emissive.w > 0.0) {
        float mip_scale = exp2(frame.render_params.z);
        grad_x = dFdx(in_uv) * mip_scale;
        grad_y = dFdy(in_uv) * mip_scale;
        uv = rve_parallax_uv(grad_x, grad_y);
    }
#endif
#ifdef TREE
    vec4 base_sample = tree_base_sample(uv, grad_x, grad_y);
#else
    vec4 base_sample = rve_lit_sample(RVE_BASE_COLOR_TEXTURE, uv, grad_x, grad_y, 0);
#endif
    vec4 metallic_roughness_sample = rve_lit_sample(RVE_METALLIC_ROUGHNESS_TEXTURE, uv, grad_x, grad_y, 1);
    float roughness_sample = rve_lit_sample(RVE_ROUGHNESS_TEXTURE, uv, grad_x, grad_y, 5).r;
    float metallic_sample = rve_lit_sample(RVE_METALLIC_TEXTURE, uv, grad_x, grad_y, 6).r;
    vec3 normal_sample = rve_lit_sample(RVE_NORMAL_TEXTURE, uv, grad_x, grad_y, 2).rgb;
    vec3 emissive_sample = rve_lit_sample(RVE_EMISSIVE_TEXTURE, uv, grad_x, grad_y, 3).rgb;
    float occlusion = rve_lit_sample(RVE_OCCLUSION_TEXTURE, uv, grad_x, grad_y, 4).r;
    vec3 geometric_normal = safe_normalize(in_normal, vec3(0.0, 0.0, 1.0));
    vec3 normal = geometric_normal;
    if (RVE_MATERIAL.parameters.w > 0.5) {
        vec3 tangent_normal = normal_sample * 2.0 - 1.0;
        if (RVE_MATERIAL.parameters.w > 1.5) {
            tangent_normal.z = sqrt(max(0.0, 1.0 - dot(tangent_normal.xy, tangent_normal.xy)));
        }
        tangent_normal.xy *= RVE_MATERIAL.parameters.z;
        normal = rve_perturb_normal(tangent_normal);
    } else if (!RVE_FRONT_FACING) {
        normal = -normal;
    }
    if (!RVE_FRONT_FACING) {
        geometric_normal = -geometric_normal;
    }
#ifdef BILLBOARD_TRANSITION
    // The picture seen from behind is the mirrored model: only the depth of its normal turns.
    bool billboard_back = card_push.list_offset >= FAR_RANGE && !gl_FrontFacing;
    if (billboard_back) {
        normal = reflect(-normal, geometric_normal);
    }
#endif
#ifdef TREE
    // Leaves share the normal of the crown on both sides: undo the back-face flips above.
#ifdef BILLBOARD_TRANSITION
    if (!billboard_back)
#endif
    if (RVE_MATERIAL.tree_parameters.x > 0.5 && !gl_FrontFacing) {
        normal = -normal;
        geometric_normal = -geometric_normal;
    }
#endif
    Surface result;
    result.uv = uv;
    result.albedo = base_sample.rgb * RVE_MATERIAL.base_color.rgb * in_color.rgb;
#ifdef RVE_LIT_WATER_FILM
    float fill = in_instance_film.x >= 1.0 ? in_instance_film.x - 1.0 : RVE_MATERIAL.film_parameters.x;
    result.water_coverage = fill;
    // Exactly dry/full and no-map materials take no extra texture sample. R = elevation,
    // the opposite of POM ray depth. Sample the visible point, not the undisplaced UV.
    if (fill > 0.0 && fill < 1.0 && RVE_MATERIAL.film_parameters.y > 0.5) {
        float height = clamp(rve_lit_sample(RVE_USER_TEXTURE7, uv, grad_x, grad_y).r, 0.0, 1.0);
        const float band = 0.08;
        float start = height * (1.0 - band);
        result.water_coverage = smoothstep(start, start + band, fill);
    }
    if (result.water_coverage > 0.0) {
        result.albedo *= mix(1.0, 0.84, result.water_coverage);
    }
#endif
    result.position = in_world_position + frame.view_origin.xyz;
    result.opacity = base_sample.a * RVE_MATERIAL.alpha_parameters.x;
    result.geometric_normal = geometric_normal;
    result.normal = normal;
    result.metallic = clamp(
        RVE_MATERIAL.parameters.x * metallic_roughness_sample.b * metallic_sample, 0.0, 1.0
    );
    result.roughness = clamp(
        RVE_MATERIAL.parameters.y * metallic_roughness_sample.g * roughness_sample, 0.0, 1.0
    );
    result.occlusion = mix(1.0, occlusion, RVE_MATERIAL.alpha_parameters.w);
    result.emissive = RVE_MATERIAL.emissive.rgb * emissive_sample;
#ifdef RIBBON
    result.opacity *= in_color.a;
    result.emissive *= in_color.rgb;
#endif
    return result;
#endif
}

#ifndef CUSTOM_SURFACE
void surface(inout Surface s) { }
#endif

// CUSTOM_SURFACE_INSERTION_POINT

// Depth variants keep the surface above and define their own main.
#ifndef DEPTH_ONLY
// Анизотропный сэмплер материалов, доступный в каждом варианте шейдера.
#ifdef TERRAIN
#define RVE_SURFACE_SAMPLER terrain_material_sampler
#elif defined(BINDLESS)
#define RVE_SURFACE_SAMPLER rve_bindless_sampler
#else
#define RVE_SURFACE_SAMPLER material_sampler
#endif
#ifdef rve_decals
struct RveProjector {
    vec4 row_x;
    vec4 row_y;
    vec4 row_z;
    vec4 tint_scale;
    vec4 texture_slot;
};
layout(set = 3, binding = 0, std140) uniform RveDecalList {
    vec4 counts;
    RveProjector projectors[16];
} rve_decal_list;
layout(set = 3, binding = 1) uniform texture2D rve_decal_0;
layout(set = 3, binding = 2) uniform texture2D rve_decal_1;
layout(set = 3, binding = 3) uniform texture2D rve_decal_2;
layout(set = 3, binding = 4) uniform texture2D rve_decal_3;

vec3 rve_project_decals(vec3 albedo, vec3 world_dx, vec3 world_dy) {
    vec4 point = vec4(in_world_position, 1.0);
    for (int i = 0; i < int(rve_decal_list.counts.x); ++i) {
        RveProjector p = rve_decal_list.projectors[i];
        vec3 local = vec3(dot(p.row_x, point), dot(p.row_y, point), dot(p.row_z, point));
        if (any(greaterThan(abs(local), vec3(0.5)))) continue;
        vec2 scale = vec2(1.0, -1.0) * p.tint_scale.w;
        vec2 uv = (local.xy + vec2(0.5, -0.5)) * scale;
        vec2 dx = vec2(dot(p.row_x.xyz, world_dx), dot(p.row_y.xyz, world_dx)) * scale;
        vec2 dy = vec2(dot(p.row_x.xyz, world_dy), dot(p.row_y.xyz, world_dy)) * scale;
        vec4 texel = vec4(1.0);
        int slot = int(p.texture_slot.x);
        if (slot == 0) texel = textureGrad(sampler2D(rve_decal_0, RVE_SURFACE_SAMPLER), uv, dx, dy);
        else if (slot == 1) texel = textureGrad(sampler2D(rve_decal_1, RVE_SURFACE_SAMPLER), uv, dx, dy);
        else if (slot == 2) texel = textureGrad(sampler2D(rve_decal_2, RVE_SURFACE_SAMPLER), uv, dx, dy);
        else if (slot == 3) texel = textureGrad(sampler2D(rve_decal_3, RVE_SURFACE_SAMPLER), uv, dx, dy);
        albedo = mix(albedo, p.tint_scale.rgb * texel.rgb, texel.a);
    }
    return albedo;
}
#endif

#ifndef UNLIT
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

// Множитель света проектора: маска луча и картинка. Производные — мировой позиции на пиксель.
vec3 rve_projector_light(LocalLightData light, vec3 ray, vec3 world_dx, vec3 world_dy) {
    vec3 forward = light.direction_type.xyz;
    vec3 right = light.projector_right.xyz;
    vec2 scale = light.cone_params.zw;
    uint flags = light.shadow_params.w;
    vec3 point = rve_projector_point(ray, forward, right, scale);
    float mask = rve_projector_mask(point, flags, light.projector_right.w);
    uint layer = flags & RVE_PROJECTOR_LAYER;
    if (mask <= 0.0 || layer == 0u) {
        return vec3(mask);
    }
    vec3 up = cross(right, forward);
    vec2 to_uv = vec2(0.5, -0.5);
    vec2 uv_scale = to_uv / max(point.z, 1e-6);
    vec2 dx = (vec2(dot(world_dx, right), dot(world_dx, up)) * scale
        - point.xy * dot(world_dx, forward)) * uv_scale;
    vec2 dy = (vec2(dot(world_dy, right), dot(world_dy, up)) * scale
        - point.xy * dot(world_dy, forward)) * uv_scale;
    // Сэмплер материалов повторяет картинку: выборка вместе с её следом не выходит за край.
    float texel = max(min(length(dx), length(dy)), 0.5 / float(textureSize(rve_projector_images, 0).x));
    vec2 margin = min(0.5 * (abs(dx) + abs(dy)) + vec2(texel), vec2(0.5));
    vec2 uv = clamp(point.xy * to_uv + vec2(0.5), margin, vec2(1.0) - margin);
    vec4 picture = textureGrad(
        sampler2DArray(rve_projector_images, RVE_SURFACE_SAMPLER), vec3(uv, float(layer - 1u)), dx, dy
    );
    return mask * picture.rgb * picture.a;
}
#endif

void main() {
    // Quad derivatives must run before coverage-dependent branches and discard.
    vec3 position_dx = dFdx(in_world_position);
    vec3 position_dy = dFdy(in_world_position);
#ifdef rve_ssr_mrt
    ssr_normal = vec4(0.0);
    ssr_factor = vec4(0.0);
    ssr_fallback = vec4(0.0);
#endif
#ifdef FOLIAGE_MESH
    if (!foliage_coverage(1.0, in_foliage_distance, in_foliage_stable_id, in_foliage_type)) discard;
#endif
#ifdef FOLIAGE_CARD
    if (!foliage_coverage(in_foliage_alpha, in_foliage_distance, in_foliage_stable_id, in_foliage_type)) discard;
#endif
    int debug_view = int(frame.render_params.w + 0.5);
    if (debug_view == 3) {
        out_color = vec4(1.0, 0.0, 0.0, 1.0);
        out_velocity = vec2(0.0);
        return;
    }
    Surface surface_data = rve_default_surface();
    surface(surface_data);
#ifdef rve_decals
    surface_data.albedo = rve_project_decals(surface_data.albedo, position_dx, position_dy);
#endif
#ifdef FOLIAGE_CARD
    surface_data.normal = normalize(in_normal);
    surface_data.geometric_normal = surface_data.normal;
#endif
    float surface_alpha = surface_data.opacity;
#ifdef FOLIAGE_MESH
    if (RVE_MATERIAL.alpha_parameters.z > 0.5 && RVE_MATERIAL.alpha_parameters.z < 1.5 && surface_alpha < RVE_MATERIAL.alpha_parameters.y) discard;
#endif
#ifdef ALPHA_MASK
    if (surface_alpha < RVE_MATERIAL.alpha_parameters.y) {
        discard;
    }
    float output_alpha = 1.0;
#elif defined(ALPHA_BLEND)
    float output_alpha = surface_alpha;
#else
    float output_alpha = 1.0;
#endif
    vec3 geometric_normal = surface_data.geometric_normal;
    vec3 normal = surface_data.normal;

    if (debug_view == 2) {
        out_color = vec4(normal * 0.5 + 0.5, output_alpha);
        out_velocity = vec2(0.0);
        return;
    }

    vec3 base_color = surface_data.albedo;
    float metallic = surface_data.metallic;
    float roughness = surface_data.roughness;
    float effective_roughness = max(roughness, 0.045);
    float alpha = effective_roughness * effective_roughness;
#ifndef UNLIT
    vec3 f0 = mix(vec3(0.04), base_color, metallic);

    vec3 view = safe_normalize(-rve_camera_relative_position(), geometric_normal);
    float normal_dot_view = max(dot(normal, view), 1e-4);
#ifdef TREE
    if (RVE_MATERIAL.tree_parameters.x > 0.5) {
        normal_dot_view = max(abs(dot(normal, view)), LEAF_MIN_FACING);
    }
#endif
    float coverage = 0.0;
    vec3 coat_normal = geometric_normal;
    vec3 ripple_normal = geometric_normal;
#ifdef RVE_LIT_WATER_FILM
    coverage = surface_data.water_coverage;
    if (coverage > 0.0) {
        coat_normal = safe_normalize(mix(normal, geometric_normal, 0.75), geometric_normal);
        ripple_normal = coat_normal;
        float strength = in_instance_film.y >= 1.0
            ? in_instance_film.y - 1.0 : RVE_MATERIAL.film_parameters.z;
        if (strength > 0.0) {
            float amount = coverage * strength * mix(0.5, 1.0, strength);
            ripple_normal = water_ripple_normal(coat_normal, amount, position_dx, position_dy);
        }
    }
#endif
    vec3 diffuse_color = (1.0 - metallic) * base_color;
    vec3 directional_light = safe_normalize(-frame.light_direction.xyz, geometric_normal);
    float geometric_light_dot = dot(geometric_normal, directional_light);
    if (debug_view == 4) {
#ifdef TERRAIN
        vec3 color = lod_color(in_terrain_lod & 255u)
            * (0.2 + 0.8 * max(dot(normal, directional_light), 0.0));
#elif defined(BILLBOARD_TRANSITION)
        vec3 color = lod_color(uint(card_push.list_offset >= FAR_RANGE))
            * (0.2 + 0.8 * max(dot(normal, directional_light), 0.0));
#elif defined(FOLIAGE) && defined(BINDLESS)
        vec3 color = lod_color(card_push.pass_index)
            * (0.2 + 0.8 * max(dot(normal, directional_light), 0.0));
#else
        vec3 color = lod_color(push_constants.params.x)
            * (0.2 + 0.8 * max(dot(normal, directional_light), 0.0));
#endif
        out_color = vec4(color, output_alpha);
        out_velocity = vec2(0.0);
        return;
    }
    float shadow = 1.0;
    int selected_cascade = -1;
    if (frame.shadow_params.x > 0.5) {
#ifdef BILLBOARD_TRANSITION
        vec2 crown = crown_shadow(directional_light);
#endif
        for (int cascade = 0; cascade < int(frame.shadow_params.z); ++cascade) {
            vec4 light_clip = in_shadow_clip[cascade];
#ifdef BILLBOARD_TRANSITION
            // A step along the light of an orthographic cascade changes only the depth.
            light_clip.z = max(light_clip.z + (frame.shadow_view_projections[cascade]
                * vec4(directional_light * crown.x, 0.0)).z, 0.0);
#endif
            if (light_clip.w == 0.0) {
                continue;
            }
            vec3 light_ndc = light_clip.xyz / light_clip.w;
            vec2 shadow_uv = vec2(0.5 + 0.5 * light_ndc.x, 0.5 - 0.5 * light_ndc.y);
            if (any(lessThan(shadow_uv, vec2(0.0)))
                || any(greaterThan(shadow_uv, vec2(1.0)))
                || light_ndc.z < 0.0 || light_ndc.z > 1.0) {
                continue;
            }
            selected_cascade = cascade;
            float bias = max(0.005 * (1.0 - max(geometric_light_dot, 0.0)), 0.0005);
            float cascade_shadow = 0.0;
            for (int y = -1; y <= 1; ++y) {
                for (int x = -1; x <= 1; ++x) {
                    vec2 offset = vec2(float(x), float(y)) * frame.shadow_params.y;
                    cascade_shadow += texture(
                        sampler2DArrayShadow(shadow_map, shadow_sampler),
                        vec4(shadow_uv + offset, float(cascade), light_ndc.z - bias)
                    );
                }
            }
            shadow = cascade_shadow / 9.0;
            break;
        }
#ifdef BILLBOARD_TRANSITION
        shadow *= crown.y;
#endif
    }

    vec3 direct = direct_brdf(
        directional_light,
        normal,
        view,
        f0,
        base_color,
        metallic,
        alpha,
        normal_dot_view, coat_normal, ripple_normal, coverage
    ) * frame.light_color.rgb * shadow;
    float view_depth = -(frame.view * vec4(in_world_position, 1.0)).z;
    float near_depth = frame.cluster_params.x;
    float far_depth = frame.cluster_params.y;
    int slice_z;
    if (view_depth <= near_depth) {
        slice_z = 0;
    } else if (view_depth >= far_depth) {
        slice_z = CLUSTER_GRID_Z - 1;
    } else {
        float normalized_depth = log(view_depth / near_depth) / log(far_depth / near_depth);
        slice_z = clamp(int(floor(normalized_depth * float(CLUSTER_GRID_Z))), 0, CLUSTER_GRID_Z - 1);
        float slice_start = near_depth
            * pow(far_depth / near_depth, float(slice_z) / float(CLUSTER_GRID_Z));
        if (slice_z > 0 && view_depth < slice_start) {
            --slice_z;
        }
        if (slice_z + 1 < CLUSTER_GRID_Z) {
            float slice_end = near_depth
                * pow(far_depth / near_depth, float(slice_z + 1) / float(CLUSTER_GRID_Z));
            if (view_depth >= slice_end) {
                ++slice_z;
            }
        }
    }
    ivec2 tile = ivec2(floor(
        gl_FragCoord.xy / frame.cluster_params.zw * vec2(CLUSTER_GRID_X, CLUSTER_GRID_Y)
    ));
    tile = clamp(tile, ivec2(0), ivec2(CLUSTER_GRID_X - 1, CLUSTER_GRID_Y - 1));
    uint cluster_index = uint(
        (slice_z * CLUSTER_GRID_Y + tile.y) * CLUSTER_GRID_X + tile.x
    );
    uint local_light_count = min(
        cluster_buffer.clusters[cluster_index].count,
        uint(MAX_CLUSTER_LIGHTS)
    );
    for (uint light_offset = 0; light_offset < local_light_count; ++light_offset) {
        uint light_index = cluster_buffer.clusters[cluster_index].indices[light_offset];
        if (light_index >= uint(frame.local_light_params.x + 0.5)) {
            continue;
        }
        LocalLightData local_light = local_light_buffer.lights[light_index];
        vec3 light_delta = local_light.position_range.xyz - in_world_position;
        float distance_squared = dot(light_delta, light_delta);
        vec3 local_light_direction = safe_normalize(light_delta, geometric_normal);
        float attenuation = range_attenuation(
            distance_squared,
            local_light.position_range.w
        );
        uint projector = local_light.shadow_params.w;
        if (local_light.direction_type.w > 0.5 && (projector & RVE_PROJECTOR_RECT) == 0u) {
            attenuation *= spot_attenuation(
                -local_light_direction,
                local_light.direction_type.xyz,
                local_light.cone_params.x,
                local_light.cone_params.y
            );
        }
        vec3 light_color = local_light.color_intensity.rgb;
        if (projector != 0u) {
            light_color *= rve_projector_light(local_light, -light_delta, position_dx, position_dy);
        }
        direct += direct_brdf(
            local_light_direction,
            normal,
            view,
            f0,
            base_color,
            metallic,
            alpha,
            normal_dot_view, coat_normal, ripple_normal, coverage
        ) * light_color * attenuation
            * local_shadow_visibility(local_light, geometric_normal, local_light_direction);
    }
    vec3 reflected = reflect(-view, normal);
    mat3 world_to_environment = transpose(mat3(frame.environment_rotation));
    vec3 environment_normal = world_to_environment * normal;
    vec3 environment_reflection = world_to_environment * reflected;
    vec3 irradiance = textureLod(
        samplerCube(irradiance_map, environment_sampler), environment_normal, 0.0
    ).rgb;
    float prefilter_lod = effective_roughness * 5.0;
    vec3 prefiltered = textureLod(
        samplerCube(prefiltered_map, environment_sampler), environment_reflection, prefilter_lod
    ).rgb;
    vec2 brdf = texture(
        sampler2D(brdf_lut, brdf_sampler), vec2(normal_dot_view, effective_roughness)
    ).rg;
    // Captures already contain world-space linear HDR lighting, including sky intensity.
    vec3 global_scale = mix(frame.ambient_color.rgb, vec3(frame.environment_params.x),
        frame.environment_params.z);
    vec4 pair = select_probes(in_world_position);
    prefiltered = probe_radiance(pair, global_scale * prefiltered, in_world_position,
        reflected, prefilter_lod);
    vec3 indirect_diffuse = global_scale * irradiance * diffuse_color / PI;
    vec3 base_factor = f0 * brdf.x + brdf.y;
    vec3 indirect_specular = prefiltered * base_factor;
#ifdef TREE
    if (RVE_MATERIAL.tree_parameters.x > 0.5) {
        indirect_specular *= LEAF_SPECULAR;
#ifdef rve_ssr_mrt
        base_factor *= LEAF_SPECULAR;
#endif
    }
#endif
#ifdef RVE_LIT_WATER_FILM
    if (coverage > 0.0) {
        float nv = clamp(dot(coat_normal, view), 0.0, 1.0);
        // Cosine-weighted hemispherical mean of Schlick Fresnel for incoming environment light.
        float mean_fresnel = FILM_F0 + (1.0 - FILM_F0) / 21.0;
        float through = mix(1.0, (1.0 - film_fresnel(nv)) * (1.0 - mean_fresnel), coverage);
        vec3 film_reflection = world_to_environment * reflect(-view, ripple_normal);
        vec3 film_environment = textureLod(samplerCube(prefiltered_map, environment_sampler),
            film_reflection, FILM_ROUGHNESS * 5.0).rgb;
        film_environment = probe_radiance(pair, global_scale * film_environment,
            in_world_position, reflect(-view, ripple_normal), FILM_ROUGHNESS * 5.0);
        float ripple_nv = max(dot(ripple_normal, view), 1e-4);
        vec2 film_brdf = textureLod(sampler2D(brdf_lut, brdf_sampler),
            vec2(ripple_nv, FILM_ROUGHNESS), 0.0).rg;
        indirect_diffuse *= through;
#ifdef rve_ssr_mrt
        base_factor *= through;
#endif
        indirect_specular = through * indirect_specular
            + coverage * film_environment * (FILM_F0 * film_brdf.x + film_brdf.y);
    }
#endif
#ifndef NO_SCREEN_AO
    // AO ослабляет только непрямое освещение; маска и прозрачность его не получают.
    ivec2 ao_size = textureSize(ao_image, 0);
    ivec2 ao_pixel = clamp(ivec2(gl_FragCoord.xy), ivec2(0), ao_size - 1);
    float screen_ao = texelFetch(ao_image, ao_pixel, 0).r;
    indirect_diffuse *= screen_ao;
    indirect_specular *= screen_ao;
#ifdef rve_ssr_mrt
    base_factor *= screen_ao;
#endif
#endif
#ifdef rve_ssr_mrt
    ssr_normal = vec4(normalize(mat3(frame.view) * normal), effective_roughness);
    ssr_factor = vec4(base_factor * surface_data.occlusion, 1.0);
    ssr_fallback = vec4(prefiltered * ssr_factor.rgb, 1.0);
#endif
    vec3 ambient = (indirect_diffuse + indirect_specular) * surface_data.occlusion;
    vec3 emissive = surface_data.emissive;
    vec3 lit_color = ambient + direct + emissive;
    if (debug_view == 5) {
        lit_color = selected_cascade < 0
            ? vec3(1.0, 0.0, 1.0)
            : lit_color * cascade_color(selected_cascade);
    }
#else
    vec3 lit_color = surface_data.albedo + surface_data.emissive;
#endif
    out_color = vec4(lit_color, output_alpha);
    vec2 current_ndc = in_current_clip.xy / in_current_clip.w;
    vec2 previous_ndc = in_previous_clip.xy / in_previous_clip.w;
    vec2 current_uv = vec2(current_ndc.x * 0.5 + 0.5, 0.5 - current_ndc.y * 0.5);
    vec2 previous_uv = vec2(previous_ndc.x * 0.5 + 0.5, 0.5 - previous_ndc.y * 0.5);
    out_velocity = previous_uv - current_uv;
}
#endif
