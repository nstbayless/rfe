// The picture as the signal that a console puts on its cable: one line at a time, brightness and the wave that
// carries the colour. Part of rfe (ReallyFriendlyEmulator), like cable/tv.glsl, which turns it back into a picture.
//
// Written for the clocks of each console, which src/cable.rs knows: how many colour cycles the picture is wide, and
// where in a cycle each line and each frame starts. What comes out is 16 bits each, in two channels: brightness in
// red and green, colour in blue and alpha.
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
// 0: RF, 1: composite, 2: S-Video, 3: RGB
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
// How much the console itself softens brightness and colour: a Gauss curve's width, in cycles
uniform float CABLE_LUMA;
uniform float CABLE_CHROMA;

const float TURN = 6.28318530718;

vec3 yuv(float x)
{
    // Black beside the picture
    if (x < 0.0 || x >= 1.0) return vec3(0.0);
    vec3 c = COMPAT_TEXTURE(Texture, vec2(x, at.y)).rgb;
    float y = dot(c, vec3(0.299, 0.587, 0.114));
    return vec3(y, 0.492 * (c.b - y), 0.877 * (c.r - y));
}

vec2 pack(float v)
{
    v = clamp(v * 0.5 + 0.25, 0.0, 0.99999) * 255.0;
    return vec2(floor(v) / 255.0, fract(v));
}

float random(vec2 p)
{
    vec3 q = fract(vec3(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

void main()
{
    float line = floor(floor(at.y * TextureSize.y) / CABLE_ROWS);
    // One step of this signal, in cycles
    float dt = CABLE_CYCLES / OutputSize.x;
    float luma = max(CABLE_LUMA, 0.4 * dt), chroma = max(CABLE_CHROMA, 0.4 * dt);
    float y = 0.0, y_all = 0.0, c_all = 0.0;
    vec2 uv = vec2(0.0);
    for (int i = -10; i <= 10; i++) {
        float t = float(i) * dt;
        vec3 c = yuv(at.x + t / CABLE_CYCLES);
        float w = exp(-0.5 * t * t / (luma * luma)), v = exp(-0.5 * t * t / (chroma * chroma));
        y += w * c.x;
        y_all += w;
        uv += v * c.yz;
        c_all += v;
    }
    y /= y_all;
    uv /= c_all;
    if (CABLE < 0.5) {
        // Through the air, more or less: a faint second picture, the sound's beat against the colour (0.92 MHz), noise
        y = mix(y, yuv(at.x - 5.3 / CABLE_CYCLES).x, 0.035);
        float t = at.x * CABLE_CYCLES;
        y += 0.006 * sin(TURN * (0.257 * t + 0.37 * line + 0.21 * float(FrameCount - FrameCount / 100 * 100)));
        vec2 cell = vec2(floor(gl_FragCoord.x), line + 311.0 * float(FrameCount - FrameCount / 61 * 61));
        y += 0.065 * (random(cell) + random(cell + 71.7) - 1.0);
    }
    float turn = at.x * CABLE_CYCLES + fract(CABLE_LINE * line) + CABLE_FRAME;
    float odd = line - 2.0 * floor(line * 0.5);
    float v = CABLE_PAL > 0.5 && odd > 0.5 ? -uv.y : uv.y;
    float c = uv.x * sin(TURN * fract(turn)) + v * cos(TURN * fract(turn));
    FragColor = vec4(pack(y), pack(c));
}
#endif
