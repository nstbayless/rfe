// A TV's side of cable/signal.glsl, which see: takes brightness and colour apart again, as far as that can be done.
// Part of rfe (ReallyFriendlyEmulator).
#if defined(VERTEX)
#if __VERSION__ >= 130
#define COMPAT_VARYING out
#define COMPAT_ATTRIBUTE in
#else
#define COMPAT_VARYING varying
#define COMPAT_ATTRIBUTE attribute
#endif
#ifdef GL_ES
precision highp float;
#endif
COMPAT_ATTRIBUTE vec4 VertexCoord;
COMPAT_ATTRIBUTE vec4 TexCoord;
COMPAT_VARYING vec2 at;
uniform mat4 MVPMatrix;
void main()
{
    gl_Position = MVPMatrix * VertexCoord;
    at = TexCoord.xy;
}
#elif defined(FRAGMENT)
#ifdef GL_ES
precision highp float;
#endif
#if __VERSION__ >= 130
#define COMPAT_VARYING in
#define COMPAT_TEXTURE texture
out vec4 FragColor;
#else
#define COMPAT_VARYING varying
#define COMPAT_TEXTURE texture2D
#define FragColor gl_FragColor
#endif
COMPAT_VARYING vec2 at;
uniform sampler2D Texture;
uniform vec2 TextureSize;
uniform float CABLE_CYCLES;
uniform float CABLE_LINE;
uniform float CABLE_FRAME;
uniform float CABLE_ROWS;
uniform float CABLE_PAL;
// What each sample around a point adds to it: brightness, and colour along the wave there and across it. The first is the
// point's own, then those to the right; on the left it is the same, but for the other sign of the last. It is worked out in
// src/cable.rs. All of them would be more than some graphics cards have at hand.
uniform vec3 CABLE_FILTER[18];
#define FILTER(k) (CABLE_FILTER[(k) < 0 ? -(k) : (k)] * vec3(1.0, 1.0, (k) < 0 ? -1.0 : 1.0))

const float TURN = 6.28318530718;

// One point of the signal, which has two samples. Written out for each, with places in the filter that are known beforehand:
// a loop that looks them up is several times slower on some graphics cards. Both sums, for the same reason.
#define HEAR(i) { \
    float x = (texel + float(i) - 7.5) / TextureSize.x; \
    vec4 s = x < 0.0 || x >= 1.0 ? vec4(0.25, 0.0, 0.25, 0.0) : COMPAT_TEXTURE(Texture, vec2(x, y)); \
    vec2 v = (s.xz + s.yw / 255.0) * 2.0 - 0.5; \
    left += v.x * FILTER(2 * i - 16) + v.y * FILTER(2 * i - 15); \
    right += v.x * FILTER(2 * i - 17) + v.y * FILTER(2 * i - 16); \
}

// The filter's three sums
vec3 heard(float texel, bool is_right, float y)
{
    vec3 left = vec3(0.0), right = vec3(0.0);
    HEAR(0) HEAR(1) HEAR(2) HEAR(3) HEAR(4) HEAR(5)
    HEAR(6) HEAR(7) HEAR(8) HEAR(9) HEAR(10) HEAR(11)
    HEAR(12) HEAR(13) HEAR(14) HEAR(15) HEAR(16)
    return is_right ? right : left;
}

// The colour, from what was heard along the wave and across it
vec2 colour(vec2 heard, float t, float line)
{
    float turn = TURN * fract(t + fract(CABLE_LINE * line) + CABLE_FRAME), s = sin(turn), c = cos(turn);
    float odd = line - 2.0 * floor(line * 0.5);
    return vec2(s * heard.x + c * heard.y, (c * heard.x - s * heard.y) * (CABLE_PAL * odd > 0.5 ? -1.0 : 1.0));
}

void main()
{
    float line = floor(floor(at.y * TextureSize.y) / CABLE_ROWS);
    // There are two samples in each point of what comes in, and one goes out for each.
    float n = floor(gl_FragCoord.x), texel = floor(n * 0.5), t = (n + 0.5) * CABLE_CYCLES / (2.0 * TextureSize.x);
    bool right = n - 2.0 * texel > 0.5;
    vec3 sum = heard(texel, right, at.y);
    vec2 uv = colour(sum.yz, t, line);
    float above = at.y - CABLE_ROWS / TextureSize.y;
    if (CABLE_PAL > 0.5 && above > 0.0) {
        // A PAL TV takes the mean with the line before, which has its errors the other way round.
        uv = 0.5 * (uv + colour(heard(texel, right, above).yz, t, line - 1.0));
    }
    FragColor = vec4(clamp(sum.x + vec3(1.140 * uv.y, -0.395 * uv.x - 0.581 * uv.y, 2.032 * uv.x), 0.0, 1.0), 1.0);
}
#endif
