// The picture as the signal that a console puts on its cable: one line at a time, brightness and the wave that
// carries the colour, in one. Part of rfe (ReallyFriendlyEmulator), like cable/tv.glsl, which turns it back into a picture.
//
// Written for the clocks of each console, which src/cable.rs knows: how many colour cycles the picture is wide, and
// where in a cycle each line and each frame starts. Each point has two samples of 16 bits, the left one in red and green.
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
uniform vec2 OutputSize;
uniform int FrameCount;
// 0: RF, 1: composite
uniform float CABLE;
// The picture's width in cycles of the colour signal
uniform float CABLE_CYCLES;
// What is added for each line, and where this frame starts: parts of a cycle
uniform float CABLE_LINE;
uniform float CABLE_FRAME;
// Lines of the picture for each line of the TV: more than one if a core draws finer than the console did
uniform float CABLE_ROWS;
// Is every other line's V the other way round?
uniform float CABLE_PAL;
// How far the console itself smears brightness and colour, to each side, in cycles
uniform vec2 CABLE_REACH;
// What is taken as one pixel, in cycles
uniform float CABLE_CELL;

const float TURN = 6.28318530718;

vec4 pack(vec2 v)
{
    v = clamp(v * 0.5 + 0.25, 0.0, 0.99999) * 255.0;
    return vec4(floor(v) / 255.0, fract(v)).xzyw;
}

float random(vec2 p)
{
    vec3 q = fract(vec3(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

// How much of a filter (a raised cosine) is left of a place, as a part of its reach
vec4 left_of(vec4 t)
{
    t = clamp(t, -1.0, 1.0);
    return 0.5 + 0.5 * t + sin(0.5 * TURN * t) / TURN;
}

void main()
{
    float line = floor(floor(at.y * TextureSize.y) / CABLE_ROWS);
    // Both samples, in cycles
    vec2 t = (floor(gl_FragCoord.x) * 2.0 + vec2(0.5, 1.5)) * CABLE_CYCLES / (2.0 * OutputSize.x);
    vec4 reach = CABLE_REACH.xxyy;
    // Each pixel is one colour all over, so a filter only has to know how much of it is in each.
    float first = floor((t.x - CABLE_REACH.y) / CABLE_CELL), count = floor((t.y + CABLE_REACH.y) / CABLE_CELL) - first;
    vec4 before = vec4(0.0);
    vec2 y = vec2(0.0), u = vec2(0.0), v = vec2(0.0);
    for (int i = 0; i < 24; i++) {
        if (float(i) > count) break;
        float n = first + float(i), x = (n + 0.5) * CABLE_CELL / CABLE_CYCLES;
        vec4 now = left_of(((n + 1.0) * CABLE_CELL - t.xyxy) / reach);
        // Black beside the picture
        vec3 c = x < 0.0 || x >= 1.0 ? vec3(0.0) : COMPAT_TEXTURE(Texture, vec2(x, at.y)).rgb;
        vec4 w = now - before;
        float bright = dot(c, vec3(0.299, 0.587, 0.114));
        y += w.xy * bright;
        u += w.zw * (c.b - bright);
        v += w.zw * (c.r - bright);
        before = now;
    }
    if (CABLE < 0.5) {
        // Through the air, more or less: a faint second picture, the sound's beat against the colour (0.92 MHz), noise
        float old = at.x - 5.3 / CABLE_CYCLES;
        y = mix(y, vec2(old < 0.0 ? 0.0 : dot(COMPAT_TEXTURE(Texture, vec2(old, at.y)).rgb, vec3(0.299, 0.587, 0.114))), 0.035);
        y += 0.006 * sin(TURN * (0.257 * t.x + 0.37 * line + 0.21 * float(FrameCount - FrameCount / 100 * 100)));
        vec2 cell = vec2(floor(gl_FragCoord.x) * 2.0, line + 311.0 * float(FrameCount - FrameCount / 61 * 61));
        y += 0.13 * vec2(random(cell), random(cell + vec2(1.0, 0.0))) - 0.065;
    }
    vec2 turn = TURN * fract(t + fract(CABLE_LINE * line) + CABLE_FRAME);
    float odd = line - 2.0 * floor(line * 0.5);
    FragColor = pack(y + 0.492 * u * sin(turn) + (CABLE_PAL * odd > 0.5 ? -0.877 : 0.877) * v * cos(turn));
}
#endif
