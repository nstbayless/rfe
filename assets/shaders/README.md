# Shaders

In RetroArch's GLSL format (`.glslp` presets, `.glsl` passes). Each file states its author and licence
(GPL, MIT or public domain) at its top.

All but those below are unchanged from [libretro/glsl-shaders](https://github.com/libretro/glsl-shaders).

`crt/newpixie-crt` is by Mattias Gustavsson (MIT or public domain), adapted to slang by hunterk for
[libretro/slang-shaders](https://github.com/libretro/slang-shaders), and from there to GLSL for
rfe. Changed: its "Interference" (the waves) is on in the preset, and goes up to five times as strong.

`crt/bcdi-crt` and `crt/bcdi-crt-seattle` are presets from Bayless CDi (`bayless-crt4` and
`crt-bayless-seattle` there), with their paths adapted. They set up CRT Royale by TroggleMonkey (GPL),
whose files are unchanged.

`crt/bcdi-crt-sega`, `crt/sega-waves-beam` and `crt/sega-waves-pi` are presets by nstbayless, with
their paths adapted. Their first pass, `sega-waves.glsl`, is by nstbayless too: the waves of an RF
cable. Changed for rfe: the waves are as dense as in RetroArch whatever the texture's size, "Wave
Intensity" works, and "Wave Speed", which did nothing, is gone. The passes after it are from
libretro/glsl-shaders, unchanged. `CRT-Beam.glsl` does not state a licence.

`cable/signal`, `cable/tv` and `cable/direct` are by nstbayless, for rfe: what RF, composite, S-Video and RGB make of a picture. They need
each console's clocks, which src/cable.rs gives them, so they are no presets of their own, and work in no other program.
