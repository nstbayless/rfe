# Shaders

In RetroArch's GLSL format (`.glslp` presets, `.glsl` passes). Each file states its author and licence
(GPL, MIT or public domain) at its top.

All but one are unchanged from [libretro/glsl-shaders](https://github.com/libretro/glsl-shaders).

`crt/newpixie-crt` is by Mattias Gustavsson (MIT or public domain), adapted to slang by hunterk for
[libretro/slang-shaders](https://github.com/libretro/slang-shaders), and from there to GLSL for
rfe. Changed: its "Interference" (the waves) is on in the preset, and goes up to five times as strong.

`crt/bayless-crt` and `crt/bayless-crt-seattle` are presets from Bayless CDi (`bayless-crt4` and
`crt-bayless-seattle` there), with their paths adapted. They set up CRT Royale by TroggleMonkey (GPL),
whose files are unchanged.
