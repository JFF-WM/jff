// CAS (contrast adaptive sharpening), after AMD FidelityFX CAS 1.0, sharpen only. Runs on the
// window's picture already stretched to the output size with linear sampling.
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
// One pixel of `tex`, in texture coordinates.
uniform vec2 texel;
// 0 to 1, how hard it sharpens.
uniform float sharpness;

varying vec2 uv;

void main() {
    //  a b c
    //  d e f
    //  g h i
    vec3 a = texture2D(tex, uv + vec2(-texel.x, -texel.y)).rgb;
    vec3 b = texture2D(tex, uv + vec2(0.0, -texel.y)).rgb;
    vec3 c = texture2D(tex, uv + vec2(texel.x, -texel.y)).rgb;
    vec3 d = texture2D(tex, uv + vec2(-texel.x, 0.0)).rgb;
    vec3 e = texture2D(tex, uv).rgb;
    vec3 f = texture2D(tex, uv + vec2(texel.x, 0.0)).rgb;
    vec3 g = texture2D(tex, uv + vec2(-texel.x, texel.y)).rgb;
    vec3 h = texture2D(tex, uv + vec2(0.0, texel.y)).rgb;
    vec3 i = texture2D(tex, uv + vec2(texel.x, texel.y)).rgb;

    vec3 mn = min(min(min(d, e), min(f, b)), h);
    vec3 mn2 = min(min(min(mn, a), min(c, g)), i);
    mn += mn2;
    vec3 mx = max(max(max(d, e), max(f, b)), h);
    vec3 mx2 = max(max(max(mx, a), max(c, g)), i);
    mx += mx2;

    vec3 amp = clamp(min(mn, 2.0 - mx) / max(mx, vec3(1.0e-6)), 0.0, 1.0);
    amp = sqrt(amp);

    float peak = -1.0 / mix(8.0, 5.0, clamp(sharpness, 0.0, 1.0));
    vec3 w = amp * peak;
    // Not capped at 1: an HDR output has light above it. There `2.0 - mx` is below 0 and
    // `amp` is 0, so nothing is sharpened that bright.
    vec3 pix = max((b * w + d * w + f * w + h * w + e) / (1.0 + 4.0 * w), 0.0);
    gl_FragColor = vec4(pix, 1.0);
}
