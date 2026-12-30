precision highp float;

#if defined(DEBUG_FLAGS)
uniform float niri_tint;
#endif

uniform float niri_alpha;
uniform float niri_scale;
uniform vec2 niri_size;
varying vec2 niri_v_coords;

uniform vec2 u_half_size;
uniform float u_radius;
uniform float u_rounding_power;
uniform vec4 u_color;

float superellipse_sdf(vec2 p, vec2 b, float r, float power) {
    float n = max(power, 1.0);
    vec2 q = max(abs(p) - b + vec2(r), vec2(0.0));
    float lp = pow(pow(q.x, n) + pow(q.y, n), 1.0 / n);
    return lp + min(max(abs(p.x) - b.x + r, abs(p.y) - b.y + r), 0.0) - r;
}

void main() {
    vec2 p = (niri_v_coords - vec2(0.5)) * niri_size;
    float d = superellipse_sdf(p, u_half_size, u_radius, u_rounding_power);
    float aa = max(1.0 / max(niri_scale, 1.0), 0.5);
    float mask = 1.0 - smoothstep(-aa, aa, d);
    gl_FragColor = vec4(u_color.rgb, u_color.a * mask * niri_alpha);
}
