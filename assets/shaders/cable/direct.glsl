// S-Video and RGB: nothing is mixed, so no signal has to be made and taken apart as in cable/signal.glsl. Each part of the
// picture is only as sharp as the cable, the console and the TV leave it. Part of rfe (ReallyFriendlyEmulator).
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
// 2: S-Video, 3: RGB
uniform float CABLE;
uniform float CABLE_CYCLES;
uniform float CABLE_ROWS;
uniform float CABLE_PAL;
uniform float CABLE_CELL;
// How far each filter goes to each side, in cycles: brightness, what its edges are lifted against, and colour
uniform vec3 CABLE_REACHES;

const float TURN = 6.28318530718;

// How much of a filter (a raised cosine) is left of a place, as a part of its reach
vec3 left_of(vec3 t)
{
    t = clamp(t, -1.0, 1.0);
    return 0.5 + 0.5 * t + sin(0.5 * TURN * t) / TURN;
}

void main()
{
    float t = at.x * CABLE_CYCLES, far = CABLE > 2.5 ? CABLE_REACHES.x : CABLE_REACHES.z;
    float first = floor((t - far) / CABLE_CELL), count = floor((t + far) / CABLE_CELL) - first;
    float above = at.y - CABLE_ROWS / TextureSize.y;
    vec3 before = vec3(0.0), rgb = vec3(0.0), tint = vec3(0.0);
    float y = 0.0;
    for (int i = 0; i < 40; i++) {
        if (float(i) > count) break;
        float n = first + float(i), x = (n + 0.5) * CABLE_CELL / CABLE_CYCLES;
        vec3 now = left_of(((n + 1.0) * CABLE_CELL - t) / CABLE_REACHES), w = now - before;
        before = now;
        if (CABLE > 2.5) {
            rgb += w.x * COMPAT_TEXTURE(Texture, vec2(clamp(x, 0.0, 0.9999), at.y)).rgb;
        } else if (x >= 0.0 && x < 1.0) {
            vec3 c = COMPAT_TEXTURE(Texture, vec2(x, at.y)).rgb;
            y += (1.3 * w.x - 0.3 * w.y) * dot(c, vec3(0.299, 0.587, 0.114));
            // A PAL TV takes the mean with the line before.
            tint += w.z * (CABLE_PAL > 0.5 && above > 0.0 ? 0.5 * (c + COMPAT_TEXTURE(Texture, vec2(x, above)).rgb) : c);
        }
    }
    if (CABLE < 2.5) rgb = y + tint - dot(tint, vec3(0.299, 0.587, 0.114));
    FragColor = vec4(clamp(rgb, 0.0, 1.0), 1.0);
}
#endif
