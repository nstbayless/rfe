// Interference waves of an RF cable, as on a Sega CD. By nstbayless.

// Parameter lines go here:
#pragma parameter INTENSITY "Wave Intensity" 0.5 0.0 1.0 0.05

#define USE_INTEGER_MATH 1

#if defined(VERTEX)

#if __VERSION__ >= 130
#define COMPAT_VARYING out
#define COMPAT_ATTRIBUTE in
#define COMPAT_TEXTURE texture
#else
#define COMPAT_VARYING varying 
#define COMPAT_ATTRIBUTE attribute 
#define COMPAT_TEXTURE texture2D
#endif

#ifdef GL_ES
#define COMPAT_PRECISION mediump
#else
#define COMPAT_PRECISION
#endif

COMPAT_ATTRIBUTE vec4 VertexCoord;
COMPAT_ATTRIBUTE vec4 COLOR;
COMPAT_ATTRIBUTE vec4 TexCoord;
COMPAT_VARYING vec4 COL0;
COMPAT_VARYING vec4 TEX0;

uniform mat4 MVPMatrix;
uniform COMPAT_PRECISION int FrameDirection;
uniform COMPAT_PRECISION int FrameCount;
uniform COMPAT_PRECISION vec2 OutputSize;
uniform COMPAT_PRECISION vec2 TextureSize;
uniform COMPAT_PRECISION vec2 InputSize;

void main()
{
    gl_Position = MVPMatrix * VertexCoord;
    COL0 = COLOR;
    TEX0.xy = TexCoord.xy;
}

#elif defined(FRAGMENT)

#if __VERSION__ >= 130
#define COMPAT_VARYING in
#define COMPAT_TEXTURE texture
out vec4 FragColor;
#else
#define COMPAT_VARYING varying
#define FragColor gl_FragColor
#define COMPAT_TEXTURE texture2D
#endif

#ifdef GL_ES
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
#define COMPAT_PRECISION mediump
#else
#define COMPAT_PRECISION
#endif

uniform COMPAT_PRECISION int FrameDirection;
uniform COMPAT_PRECISION int FrameCount;
uniform COMPAT_PRECISION vec2 OutputSize;
uniform COMPAT_PRECISION vec2 TextureSize;
uniform COMPAT_PRECISION vec2 InputSize;
uniform sampler2D Texture;
COMPAT_VARYING vec4 TEX0;

// compatibility #defines
#define Source Texture
#define vTexCoord TEX0.xy

#define SourceSize vec4(TextureSize, 1.0 / TextureSize) //either TextureSize or InputSize
#define outsize vec4(OutputSize, 1.0 / OutputSize)

#ifdef PARAMETER_UNIFORM
// All parameter floats need to have COMPAT_PRECISION in front of them
uniform COMPAT_PRECISION float INTENSITY;
#else
#define INTENSITY 0.5
#endif

#define MX 80.0
#define MY 120.0
#define OFFSET 0.22

// The waves were made for a picture of 320x224 in a texture of 1024x1024, as RetroArch has it.
// This keeps them the same whatever the sizes are.
#define PLACE (vTexCoord * TextureSize / InputSize * vec2(320.0, 224.0) / 1024.0)

// these must be integers in order for mod-t calculation to work.
#define ROTATE_PERIOD 1000.0
#define ROTATE_PERIOD2 1319.0
#define SPEED_PERIOD 3.0
#define CURVY_PERIOD 1803.0
#define INTENSITY_PERIOD 1907.0
#define TAU 6.2831853
#define FRAME_RATE 60.0

vec3 vecadd(vec3 v, float b)
{
    return vec3(min(1.0, v.r + b), min(1.0, v.g + b), min(1.0, v.b + b));
}

vec3 vecmult(vec3 v, float b)
{
    return vec3(min(1.0, v.r * b), min(1.0, v.g * b), min(1.0, v.b * b));
}

float curvefun(float t)
{
    return sin(0.5 * t) + cos(0.2 * t) + 2.0 * sin(t * 0.15) + 3.0 * cos(t * 0.11);
}

int imod(int a, int b)
{
    return a - b * (a / b);
}

int zmod(int x, int y, int b)
{
    int xr = imod(x, 16);
    int v = xr * y;
    for (int i = 0; i < x / 16; i++)
    {
        v += 16 * y;
        v = imod(v, b);
    }
    return v;
}

int sqmod(int n, int a)
{
#define SQMODTYPE 4

#if SQMODTYPE == 0
    return imod(n * n, a);
#elif SQMODTYPE == 1
    int m = n/2;
    n = n - m;
    return imod(
        imod(n * n, a) + imod(m * m, a) + 2 * imod(m * n, a)
    , a);
#elif SQMODTYPE == 2
    int m = n/4;
    n = n - m * 3;
    return imod(
        9 * imod(m * m, a) + 6 * imod(m * n, a) + imod(n * n, a)
    , a);
#elif SQMODTYPE == 3
    int m = n/16;
    n = n - m * 15;
    return imod(
        225 * imod(m * m, a) + 30 * imod(m * n, a) + imod(n * n, a)
    , a);
#elif SQMODTYPE == 4
    int m = n/64;
    n = n - m * 63;
    return imod(
        imod(
            249 * imod(m * m, a) + 126 * imod(m * n, a) + imod(n * n, a)
        , a)
        + 15 * imod(
            248 * imod(m * m, a)
        , a)
    , a);
#elif SQMODTYPE == 5
    int m = n/128;
    n = n - m * 127;
    return imod(
        imod(
            16129 * imod(m * m, a) + 254 * imod(m * n, a) + imod(n * n, a)
        , a)
    , a);
#endif
}

void main()
{
    vec3 color = COMPAT_TEXTURE(Source, vTexCoord).rgb;
    float tx = PLACE.x - 0.5;
    float ty = PLACE.y - 0.5;
    
    float tr = float(imod(FrameCount, int(ROTATE_PERIOD * FRAME_RATE))) / FRAME_RATE;
    float tr2 = float(imod(FrameCount, int(ROTATE_PERIOD2 * FRAME_RATE))) / FRAME_RATE;
    float ts = float(imod(FrameCount, int(SPEED_PERIOD * FRAME_RATE))) / FRAME_RATE;
    float tcurve = float(imod(FrameCount, int(CURVY_PERIOD * FRAME_RATE))) / FRAME_RATE;
    float tintensity = float(imod(FrameCount, int(INTENSITY_PERIOD * FRAME_RATE))) / FRAME_RATE;
    int SPF = int(SPEED_PERIOD * FRAME_RATE);
    int tsn = imod(FrameCount, SPF) - SPF / 2;
    
    
    float mx = MX * sin(tr * TAU / ROTATE_PERIOD);
    float my = MY * (1.0 + 0.2 * cos(tr2 * TAU / ROTATE_PERIOD2));

    float curvep = sin(tcurve * TAU / CURVY_PERIOD) * 0.03 + 0.05;
    float ox = curvep * curvefun(5.0 * (tx * my - ty * mx)); // curve amount
    float intensity = 0.5 + 0.5 * sin(tintensity * TAU / INTENSITY_PERIOD);
#if USE_INTEGER_MATH
    int tsq = 4 * SPF;
    float tadj = float(sqmod(tsn, tsq)) / float(tsq);
    float tspeedp = 0.5 + 0.5 * cos(float(tsn) / float(SPF) * TAU);
    float phase = (tx * mx + ty * my + ox + tadj);
#else
    float phase = (tx * mx + ty * my + ox + (sin(ts * TAU / SPEED_PERIOD)) * TAU * SPEED_PERIOD * 0.25);
    float tspeedp = 0.5 - 0.5 * cos(ts * TAU / SPEED_PERIOD * 2.0);
#endif

    // ranges from 0-1; value of the hum band at this point.
    float p = (sin(TAU * phase) * 0.5 * (tspeedp * 0.80 + 0.2) + 0.5);
    
    FragColor = vec4(vecmult(color, p * (0.10 + 0.23 * intensity) * 2.0 * INTENSITY + 1.0), 1.0);
} 
#endif
