#version 100
//_DEFINES
#if defined(EXTERNAL)
#extension GL_OES_EGL_image_external : require
#endif

// Pixel positions reach the thousands: half precision would blur the edge by whole pixels.
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
varying vec2 v_coords;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif

// The glass loupe of the zoom's band mode: the strip of the monitor's own frame, drawn through a
// rounded lens. Everything is in pixels of that frame, not of the framebuffer, and positions on
// the screen are worked out from `v_coords`, so it does not matter how the framebuffer is
// flipped or rotated.
//
// The texture is the monitor's frame, `tex_size` big. `src_loc` is where the drawn part starts
// in it and `level` how many times it is enlarged, so the fragment lands at
// `(v_coords * tex_size - src_loc) * level` from the top left of the element: `sp`.
uniform vec2 tex_size;
uniform vec2 src_loc;
uniform float level;

// The lens, in the element's own pixels: its rectangle, and the radius of its corners.
uniform vec2 shape_min;
uniform vec2 shape_max;
uniform float radius;

// The pointer, as a point of the frame and as a point of the element. What is under it stays
// under it, so the lens bends the picture only away from the pointer's row.
uniform vec2 pointer_tex;
uniform vec2 pointer_local;

// How much the picture bends towards the lens's top and bottom edge (0 for none, 1 a lot), and
// how far red and blue part there (0 for none).
uniform float refraction;
uniform float chroma;

// The room the element has outside the lens for its shadow, and the size of a logical pixel.
uniform float margin;
uniform float px;

// Signed distance to the rounded rectangle: negative inside, positive outside.
float lens_distance(vec2 p) {
    vec2 center = 0.5 * (shape_min + shape_max);
    vec2 half_size = 0.5 * (shape_max - shape_min);
    float r = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(p - center) - (half_size - vec2(r));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// The frame at `at`, a point of the frame in pixels.
vec4 fetch(vec2 at) {
    vec4 c = texture2D(tex, clamp(at / tex_size, vec2(0.0), vec2(1.0)));
#if defined(NO_ALPHA)
    c = vec4(c.rgb, 1.0);
#endif
    return c;
}

void main() {
    vec2 at = v_coords * tex_size;
    vec2 sp = (at - src_loc) * level;
    float dist = lens_distance(sp);
    float inside = clamp(0.5 - dist, 0.0, 1.0);

    // Outside the lens there is only its shadow, black, fading out over `margin` pixels.
    float shadow = 0.0;
    if (dist > 0.0) {
        float fall = 1.0 - smoothstep(0.0, margin, dist);
        shadow = 0.38 * fall * fall;
    }

    float center_y = 0.5 * (shape_min.y + shape_max.y);
    float half_h = 0.5 * (shape_max.y - shape_min.y);

    // A lens that is round along the strip: the picture is as enlarged as the zoom says on the
    // pointer's row, and shows more of its surroundings the nearer it gets to the edge.
    float t = clamp((sp.y - pointer_local.y) / half_h, -1.0, 1.0);
    float bend = refraction * t * t;
    float dy = at.y - pointer_tex.y;
    vec4 color;
    if (chroma > 0.0) {
        vec4 r = fetch(vec2(at.x, pointer_tex.y + dy * (1.0 + bend * (1.0 + 0.25 * chroma))));
        vec4 g = fetch(vec2(at.x, pointer_tex.y + dy * (1.0 + bend)));
        vec4 b = fetch(vec2(at.x, pointer_tex.y + dy * (1.0 + bend * (1.0 - 0.25 * chroma))));
        color = vec4(r.r, g.g, b.b, g.a);
    } else {
        color = fetch(vec2(at.x, pointer_tex.y + dy * (1.0 + bend)));
    }

    // Light on the glass, all of it white over the picture.
    float within = max(-dist, 0.0);
    float ny = clamp((sp.y - center_y) / half_h, -1.0, 1.0);
    // the rim: a thin edge, brighter on top than at the bottom
    float rim = 1.0 - smoothstep(0.0, 1.6 * px, within);
    float rim_light = mix(0.75, 0.25, 0.5 + 0.5 * ny);
    // a soft glow just inside it
    float glow = 0.10 * (1.0 - smoothstep(0.0, 10.0 * px, within));
    // the sky's reflection on the upper part
    float sky = 0.05 * (1.0 - smoothstep(0.0, 0.45, 0.5 + 0.5 * ny));
    // a slanted streak that slides along as the pointer moves
    float width = shape_max.x - shape_min.x;
    float diag = sp.x - 1.2 * (sp.y - center_y);
    float streak_at = shape_min.x + 0.3 * width + 0.35 * pointer_local.x;
    float streak = 0.07 * (1.0 - smoothstep(0.0, 0.08 * width, abs(diag - streak_at)));
    float white = clamp(rim * rim_light + glow + sky + streak, 0.0, 0.9);
    color.rgb = color.rgb * (1.0 - white) + vec3(white) * color.a;

    // Premultiplied alpha: the lens where it is, the shadow where it is not.
    vec4 result = vec4(color.rgb * inside, color.a * inside + shadow * (1.0 - inside));
    result = result * alpha;

#if defined(DEBUG_FLAGS)
    if (tint == 1.0)
        result = vec4(0.0, 0.2, 0.0, 0.2) + result * 0.8;
#endif

    gl_FragColor = result;
}
