Which cores there are, and what is said of them, comes from libretro's server (src/catalog.rs): its list of
files for each kind of device, and the .info files of https://github.com/libretro/libretro-core-info (MIT, see
LICENSE). rfe asks for both when a core is to be chosen, once a day at most.

- info.zip, lists.json: both as they were on 2026-12-30, for when rfe has not asked yet or cannot. Made with
  update.sh, unchanged.
- notes.json: rfe's own, for what the server does not say or has wrong: the order, BIOS files, streaming. It does
  not decide which cores there are.
