descriptions.json: what libretro says of each core rfe knows (`cores::for_system`), as shown where a core
is chosen. It is the `description` of the core's .info file in https://github.com/libretro/libretro-core-info
(MIT, see LICENSE), as of 2026-12-30, unchanged.

Which BIOS files are needed is not taken from there but from src/cores.rs: the .info files go by core
rather than by console, and are wrong for some.
