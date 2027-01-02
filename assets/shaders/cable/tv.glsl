// A TV's side of cable/signal.glsl, which see: takes brightness and colour apart again, as far as the cable lets it.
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
// The game's own picture
uniform sampler2D OrigTexture;
uniform vec2 TextureSize;
uniform float CABLE;
uniform float CABLE_CYCLES;
uniform float CABLE_LINE;
uniform float CABLE_FRAME;
uniform float CABLE_ROWS;
uniform float CABLE_PAL;

const float TURN = 6.28318530718;
// Half as long as the TV's colour filter, in cycles. Whole cycles fit in it, so that even brightness is no colour.
const float REACH = 2.0;

float unpack(vec2 v)
{
    return ((v.x + v.y / 255.0) - 0.25) * 2.0;
}

// What the wave says at a place, for both colours, where `line` has it
vec2 carrier(float x, float line)
{
    float turn = TURN * fract(x * CABLE_CYCLES + fract(CABLE_LINE * line) + CABLE_FRAME);
    float odd = line - 2.0 * floor(line * 0.5);
    return vec2(sin(turn), CABLE_PAL > 0.5 && odd > 0.5 ? -cos(turn) : cos(turn));
}

void main()
{
    float dt = CABLE_CYCLES / TextureSize.x;
    vec3 rgb;
    if (CABLE > 2.5) {
        // Nothing to take apart: what is left is how fine the tube can draw
        vec4 all = vec4(0.0);
        for (int i = -5; i <= 5; i++) {
            float t = float(i) * dt, w = exp(-0.5 * t * t / (0.135 * 0.135));
            all += w * vec4(COMPAT_TEXTURE(OrigTexture, vec2(clamp(at.x + t / CABLE_CYCLES, 0.0, 0.9999), at.y)).rgb, 1.0);
        }
        rgb = all.rgb / all.a;
    } else {
        float line = floor(floor(at.y * TextureSize.y) / CABLE_ROWS);
        bool apart = CABLE > 1.5;
        // How sharp the TV is, and how much it lifts edges to make up for it
        float fine = apart ? 0.14 : (CABLE > 0.5 ? 0.13 : 0.18);
        float lift = CABLE > 0.5 ? 0.3 : 0.2;
        float y = 0.0, y_all = 0.0, wide = 0.0, wide_all = 0.0, c_all = 0.0;
        vec2 uv = vec2(0.0);
        for (int i = -18; i <= 18; i++) {
            float t = float(i) * dt;
            if (abs(t) > REACH) continue;
            float x = at.x + float(i) / TextureSize.x;
            vec4 s = x < 0.0 || x >= 1.0 ? vec4(vec2(64.0, 0.0), vec2(64.0, 0.0)) / 255.0 : COMPAT_TEXTURE(Texture, vec2(x, at.y));
            float a = unpack(s.rg), b = unpack(s.ba);
            float all = apart ? a : a + b;
            float w = exp(-0.5 * t * t / (fine * fine)), v = exp(-0.5 * t * t / (0.3 * 0.3)), h = 0.5 + 0.5 * cos(TURN * 0.5 * t / REACH);
            y += w * all;
            y_all += w;
            wide += v * all;
            wide_all += v;
            uv += h * (apart ? b : all) * carrier(x, line);
            c_all += h;
        }
        uv *= 2.0 / c_all;
        y /= y_all;
        wide /= wide_all;
        if (!apart) {
            // What was taken for colour is not brightness. Each filter let a part of it through.
            float wave = dot(uv, carrier(at.x, line));
            y -= wave * exp(-0.5 * TURN * TURN * fine * fine);
            wide -= wave * exp(-0.5 * TURN * TURN * 0.3 * 0.3);
        }
        y += lift * (y - wide);
        if (CABLE_PAL > 0.5) {
            // A PAL TV takes the mean with the line before, which has its errors the other way round.
            float above = at.y - CABLE_ROWS / TextureSize.y;
            vec2 old = vec2(0.0);
            for (int i = -18; i <= 18; i++) {
                float t = float(i) * dt, x = at.x + float(i) / TextureSize.x;
                if (abs(t) > REACH || x < 0.0 || x >= 1.0 || above < 0.0) continue;
                vec4 s = COMPAT_TEXTURE(Texture, vec2(x, above));
                float b = apart ? unpack(s.ba) : unpack(s.rg) + unpack(s.ba);
                old += (0.5 + 0.5 * cos(TURN * 0.5 * t / REACH)) * b * carrier(x, line - 1.0);
            }
            uv = above < 0.0 ? uv : 0.5 * (uv + old * 2.0 / c_all);
        }
        rgb = y + vec3(1.140 * uv.y, -0.395 * uv.x - 0.581 * uv.y, 2.032 * uv.x);
    }
    FragColor = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
#endif
