// FSR 1 EASU (edge-adaptive spatial upsampling), after AMD FidelityFX FSR 1.0.
//
// `tex` holds the window's picture already stretched to the output size with nearest
// sampling, so every source texel is a flat block of it. A source texel `i` is read back at
// the middle of its block, `(i + 0.5) / in_size`, which gives the exact texel and needs no
// second copy of the window's own buffer.
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

uniform sampler2D tex;
// The size the window drew at, in texels.
uniform vec2 in_size;
// The size of `tex` and of what is drawn, in pixels.
uniform vec2 out_size;
// The size of the whole picture, and where `tex` starts in it, in pixels. They differ from
// `out_size` and zero only when the screen cut the picture (`fill`): `tex` is then a part.
uniform vec2 full_size;
uniform vec2 crop_off;

varying vec2 uv;

vec3 tap(vec2 i) {
    vec2 half_texel = 0.5 / in_size;
    vec2 at = clamp((i + 0.5) / in_size, half_texel, 1.0 - half_texel);
    // `at` is a place in the whole picture, `tex` holds the part of it from `crop_off`.
    vec2 inside = (at * full_size - crop_off) / out_size;
    vec2 half_px = 0.5 / out_size;
    return texture2D(tex, clamp(inside, half_px, 1.0 - half_px)).rgb;
}

float luma(vec3 c) {
    return c.b * 0.5 + (c.r * 0.5 + c.g);
}

float rcp(float x) {
    return 1.0 / max(x, 1.0e-6);
}

// Direction and length of the edge from the four luma samples of one quadrant, weighted by
// how close the output pixel is to that quadrant.
void set_quadrant(inout vec2 dir, inout float len, vec2 pp, bool s, bool t, bool u, bool v,
                  float la, float lb, float lc, float ld, float le) {
    float w = 0.0;
    if (s) w = (1.0 - pp.x) * (1.0 - pp.y);
    if (t) w = pp.x * (1.0 - pp.y);
    if (u) w = (1.0 - pp.x) * pp.y;
    if (v) w = pp.x * pp.y;

    float dc = ld - lc;
    float cb = lc - lb;
    float len_x = rcp(max(abs(dc), abs(cb)));
    float dir_x = ld - lb;
    dir.x += dir_x * w;
    len_x = clamp(abs(dir_x) * len_x, 0.0, 1.0);
    len_x *= len_x;
    len += len_x * w;

    float ec = le - lc;
    float ca = lc - la;
    float len_y = rcp(max(abs(ec), abs(ca)));
    float dir_y = le - la;
    dir.y += dir_y * w;
    len_y = clamp(abs(dir_y) * len_y, 0.0, 1.0);
    len_y *= len_y;
    len += len_y * w;
}

// One of the twelve taps: a lanczos-like weight along the edge direction.
void add_tap(inout vec3 acc, inout float acc_w, vec2 off, vec2 dir, vec2 len, float lob,
             float clp, vec3 c) {
    vec2 v;
    v.x = off.x * dir.x + off.y * dir.y;
    v.y = off.x * -dir.y + off.y * dir.x;
    v *= len;
    float d2 = min(v.x * v.x + v.y * v.y, clp);
    float wb = 2.0 / 5.0 * d2 - 1.0;
    float wa = lob * d2 - 1.0;
    wb *= wb;
    wa *= wa;
    wb = 25.0 / 16.0 * wb - (25.0 / 16.0 - 1.0);
    float w = wb * wa;
    acc += c * w;
    acc_w += w;
}

void main() {
    // Source position of this output pixel, texel centres on whole numbers.
    vec2 ip = floor(uv * out_size) + crop_off;
    vec2 ratio = in_size / full_size;
    vec2 pp = ip * ratio + (0.5 * ratio - 0.5);
    vec2 fp = floor(pp);
    pp -= fp;

    //      b c
    //    e f g h
    //    i j k l
    //      n o
    vec3 b = tap(fp + vec2(0.0, -1.0));
    vec3 c = tap(fp + vec2(1.0, -1.0));
    vec3 e = tap(fp + vec2(-1.0, 0.0));
    vec3 f = tap(fp);
    vec3 g = tap(fp + vec2(1.0, 0.0));
    vec3 h = tap(fp + vec2(2.0, 0.0));
    vec3 i = tap(fp + vec2(-1.0, 1.0));
    vec3 j = tap(fp + vec2(0.0, 1.0));
    vec3 k = tap(fp + vec2(1.0, 1.0));
    vec3 l = tap(fp + vec2(2.0, 1.0));
    vec3 n = tap(fp + vec2(0.0, 2.0));
    vec3 o = tap(fp + vec2(1.0, 2.0));

    float bl = luma(b), cl = luma(c), el = luma(e), fl = luma(f), gl = luma(g), hl = luma(h);
    float il = luma(i), jl = luma(j), kl = luma(k), ll = luma(l), nl = luma(n), ol = luma(o);

    vec2 dir = vec2(0.0);
    float len = 0.0;
    set_quadrant(dir, len, pp, true, false, false, false, bl, el, fl, gl, jl);
    set_quadrant(dir, len, pp, false, true, false, false, cl, fl, gl, hl, kl);
    set_quadrant(dir, len, pp, false, false, true, false, fl, il, jl, kl, nl);
    set_quadrant(dir, len, pp, false, false, false, true, gl, jl, kl, ll, ol);

    vec2 dir2 = dir * dir;
    float dir_r = dir2.x + dir2.y;
    bool zero = dir_r < (1.0 / 32768.0);
    dir_r = inversesqrt(max(dir_r, 1.0 / 32768.0));
    dir_r = zero ? 1.0 : dir_r;
    dir.x = zero ? 1.0 : dir.x;
    dir *= dir_r;

    len = len * 0.5;
    len *= len;
    float stretch = (dir.x * dir.x + dir.y * dir.y) / max(abs(dir.x), abs(dir.y));
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
    float clp = 1.0 / lob;

    vec3 min4 = min(min(f, g), min(j, k));
    vec3 max4 = max(max(f, g), max(j, k));

    vec3 acc = vec3(0.0);
    float acc_w = 0.0;
    add_tap(acc, acc_w, vec2(0.0, -1.0) - pp, dir, len2, lob, clp, b);
    add_tap(acc, acc_w, vec2(1.0, -1.0) - pp, dir, len2, lob, clp, c);
    add_tap(acc, acc_w, vec2(-1.0, 1.0) - pp, dir, len2, lob, clp, i);
    add_tap(acc, acc_w, vec2(0.0, 1.0) - pp, dir, len2, lob, clp, j);
    add_tap(acc, acc_w, vec2(0.0, 0.0) - pp, dir, len2, lob, clp, f);
    add_tap(acc, acc_w, vec2(-1.0, 0.0) - pp, dir, len2, lob, clp, e);
    add_tap(acc, acc_w, vec2(1.0, 1.0) - pp, dir, len2, lob, clp, k);
    add_tap(acc, acc_w, vec2(1.0, 0.0) - pp, dir, len2, lob, clp, g);
    add_tap(acc, acc_w, vec2(2.0, 1.0) - pp, dir, len2, lob, clp, l);
    add_tap(acc, acc_w, vec2(2.0, 0.0) - pp, dir, len2, lob, clp, h);
    add_tap(acc, acc_w, vec2(1.0, 2.0) - pp, dir, len2, lob, clp, o);
    add_tap(acc, acc_w, vec2(0.0, 2.0) - pp, dir, len2, lob, clp, n);

    vec3 pix = min(max4, max(min4, acc * (1.0 / max(acc_w, 1.0e-6))));
    gl_FragColor = vec4(pix, 1.0);
}
