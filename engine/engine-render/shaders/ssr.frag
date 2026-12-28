#version 450
layout(set=0,binding=0) uniform texture2D radiance;
layout(set=0,binding=1) uniform texture2D factor;
layout(set=0,binding=2) uniform texture2D fallback;
layout(location=0) out vec4 correction;
void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    vec4 hit = texelFetch(radiance,p,0);
    vec4 scale = texelFetch(factor,p,0);
    correction = vec4(0.0);
    if (hit.a > 0.0 && scale.a > 0.0) {
        correction.rgb = hit.a * (hit.rgb * scale.rgb - texelFetch(fallback,p,0).rgb);
    }
}
