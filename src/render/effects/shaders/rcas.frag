// FSR 1 RCAS (robust contrast adaptive sharpening), after AMD FidelityFX FSR 1.0. Runs on
// what EASU made, one texel of `tex` per output pixel.
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
// One pixel of `tex`, in texture coordinates.
uniform vec2 texel;
// `exp2(-stops)`: 1.0 is the sharpest, smaller values soften it.
uniform float sharpness;

varying vec2 uv;

// The most the sharpening may change a pixel, 1/4 - 1/16.
const float LIMIT = 0.1875;

float luma(vec3 c) {
    return c.b * 0.5 + (c.r * 0.5 + c.g);
}

void main() {
    //    b
    //  d e f
    //    h
    vec3 b = texture2D(tex, uv + vec2(0.0, -texel.y)).rgb;
    vec3 d = texture2D(tex, uv + vec2(-texel.x, 0.0)).rgb;
    vec3 e = texture2D(tex, uv).rgb;
    vec3 f = texture2D(tex, uv + vec2(texel.x, 0.0)).rgb;
    vec3 h = texture2D(tex, uv + vec2(0.0, texel.y)).rgb;

    float bl = luma(b), dl = luma(d), el = luma(e), fl = luma(f), hl = luma(h);

    // Less sharpening where the neighbourhood is noisy.
    float nz = 0.25 * (bl + dl + fl + hl) - el;
    float range = max(max(max(bl, dl), max(el, fl)), hl) - min(min(min(bl, dl), min(el, fl)), hl);
    nz = clamp(abs(nz) / max(range, 1.0e-6), 0.0, 1.0);
    nz = -0.5 * nz + 1.0;

    vec3 mn4 = min(min(b, d), min(f, h));
    vec3 mx4 = max(max(b, d), max(f, h));
    vec3 hit_min = min(mn4, e) / (4.0 * max(mx4, 1.0e-6));
    vec3 hit_max = (1.0 - max(mx4, e)) / (4.0 * mn4 - 4.0);
    vec3 lobe_rgb = max(-hit_min, hit_max);
    float lobe = max(-LIMIT, min(max(max(lobe_rgb.r, lobe_rgb.g), lobe_rgb.b), 0.0)) * sharpness;
    lobe *= nz;

    vec3 pix = (lobe * (b + d + f + h) + e) / (4.0 * lobe + 1.0);
    gl_FragColor = vec4(pix, 1.0);
}
