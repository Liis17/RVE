// SCENE_WIND_SHARED
// Tree wind in model space, shared by every pass of a tree mesh. CPU mirror: src/tree.rs,
// which reads the constants below from this file.
// Wind speed (m/s) that gives half of the maximum bend or flutter.
const float TREE_BEND_KNEE = 6.0;
const float TREE_FLUTTER_KNEE = 2.0;
// Steady lean plus two sways along the wind and one across it; the vector never exceeds 1.
const float TREE_LEAN = 0.52;
const float TREE_SWAY = 0.24;
const float TREE_BRANCH_SWAY = 0.16;
const float TREE_CROSS_SWAY = 0.25;
const float TREE_FLUTTER_SIDE = 0.75;
const float TREE_FLUTTER_UP = 0.6;
// Whole cycles per period of the shared phase, so every wave stays continuous when it wraps.
const float TREE_SWAY_CYCLES = 45.0;
const float TREE_BRANCH_CYCLES = 109.0;
const float TREE_CROSS_CYCLES = 71.0;
const float TREE_FLUTTER_SIDE_CYCLES = 397.0;
const float TREE_FLUTTER_UP_CYCLES = 541.0;
const float TREE_FLUTTER_FADE_CYCLES = 89.0;

vec3 tree_unit(vec3 value) {
    return value / max(length(value), 1e-20);
}

// wind: direction x/z, strength, gust amplitude. wind_time: gust phase x/z, gust frequency,
// periodic phase in radians. origin_phase: sway phase of the view origin, so the sway belongs
// to the world position of the root. tree: bend, flutter (model metres), leaf phase 0..1.
vec3 tree_wind(vec4 wind, vec4 wind_time, float origin_phase, mat4 model, vec3 position, vec3 tree) {
    // Gusts are sampled at the root: parts of one tree must agree where they touch.
    vec3 velocity = scene_wind(wind, wind_time.xyz, model[3].xyz);
    float speed = length(velocity);
    if (speed <= 0.0) return vec3(0.0);
    float time = wind_time.w;
    // Rows of the inverse of rotation * scale: world directions in model space.
    vec3 inverse_square = vec3(1.0) / max(vec3(
        dot(model[0].xyz, model[0].xyz),
        dot(model[1].xyz, model[1].xyz),
        dot(model[2].xyz, model[2].xyz)), vec3(1e-20));
    vec3 up = tree_unit(vec3(model[0].y, model[1].y, model[2].y) * inverse_square);
    vec3 along = (velocity * mat3(model)) * inverse_square;
    along = tree_unit(along - up * dot(along, up));
    vec3 across = cross(up, along);

    // Sway depends on position and bend only, never on the vertex phase: a leaf and its branch
    // have different phases but the same bend, and must not come apart.
    float tree_phase = dot(model[3].xz, vec2(0.37, 0.53)) + origin_phase;
    float branch_phase = tree_phase + dot(position, vec3(0.7, 0.5, 0.6));
    vec3 sway = along * (TREE_LEAN
            + TREE_SWAY * sin(TREE_SWAY_CYCLES * time + tree_phase)
            + TREE_BRANCH_SWAY * sin(TREE_BRANCH_CYCLES * time + branch_phase))
        + across * (TREE_CROSS_SWAY * sin(TREE_CROSS_CYCLES * time + branch_phase));
    float amount = length(sway);
    float chord = tree.x * amount * speed / (speed + TREE_BEND_KNEE);
    // Move along a circle around the root instead of shearing, so the crown keeps its height.
    float height = max(dot(position, up), 0.0);
    float reach = max(max(height, chord), 1e-6);
    float drop = 0.5 * chord * height / (reach * reach);
    vec3 offset = sway / max(amount, 1e-20) * (chord * sqrt(1.0 - drop * drop)) - up * (chord * drop);

    float leaf_phase = 6.28318530718 * tree.z;
    vec3 flutter = vec3(cos(leaf_phase), 0.0, sin(leaf_phase))
            * (TREE_FLUTTER_SIDE * sin(TREE_FLUTTER_SIDE_CYCLES * time + leaf_phase + tree_phase))
        + vec3(0.0, TREE_FLUTTER_UP * sin(TREE_FLUTTER_UP_CYCLES * time + 3.0 * leaf_phase), 0.0);
    float fade = 0.7 + 0.3 * sin(TREE_FLUTTER_FADE_CYCLES * time + 5.0 * leaf_phase);
    return offset + flutter * (tree.y * fade * speed / (speed + TREE_FLUTTER_KNEE));
}
