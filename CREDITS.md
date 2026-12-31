# Credits

What ReallyFriendlyEmulator is made with that others made. Details, and what was changed, are in the README.md of each folder.

## Pictures

| What | By | Licence | Where |
|---|---|---|---|
| Cartridges, discs and consoles on the main screen: [FlatUX](https://github.com/libretro/retroarch-assets/tree/master/xmb/flatux), and the folder from [Daite](https://github.com/libretro/retroarch-assets/tree/master/xmb/daite) | [baxysquare](https://github.com/baxysquare/baxy-retroarch-themes), the libretro team and contributors | CC BY 4.0 | `assets/home/media` |
| Label textures: [Seamless Abstract Pack](https://screamingbrainstudios.itch.io/seamless-abstract-pack) | Screaming Brain Studios | CC0 | `assets/home/textures` |
| Icons on games that are on a server, in the cache or kept, and for their BIOS files: [Material Icons](https://github.com/google/material-design-icons) | Google | Apache 2.0 | `assets/home/icons`, and the hand in `assets/gamepads/host/touch.png` |
| Outlines of emulated gamepads, and some host gamepads: [retroarch-assets](https://github.com/libretro/retroarch-assets) (Monochrome, Retrosystem, Daite; the Wii ones cut out or traced) | the libretro team and contributors | CC BY 4.0 | `assets/gamepads/emulated`, `host` |
| Photos that two outlines were drawn after: [6-button pad](https://commons.wikimedia.org/wiki/File:Sega-Genesis-6But-Cont.jpg), [paddle](https://commons.wikimedia.org/wiki/File:Atari-2600-Paddle-Controller-FR.jpg) | Evan-Amos | public domain | `assets/gamepads/emulated/megadrive6.svg`, `paddle.svg` |
| Most host gamepads: [Gamepad-Asset-Pack](https://github.com/AL2009man/Gamepad-Asset-Pack) | AL2009man | MIT | `assets/gamepads/host` |
| The Steam Controller of 2026, D-pads and some buttons: [Input Prompts](https://kenney.nl/assets/input-prompts) | Kenney | CC0 | `assets/gamepads/host`, `assets/gamepads/glyphs` |
| [8BitDo Micro](https://commons.wikimedia.org/wiki/File:8BitDo_Micro.jpg), cut out and brightened | NegiEion | CC BY 4.0 | `assets/gamepads/host/8bitdomicro.png` |
| Steam's logo: [Simple Icons](https://github.com/simple-icons/simple-icons) | Simple Icons contributors (a trademark of Valve) | CC0 | `assets/gamepads/host/steaminput.png` |
| Keyboard: [Breeze icons](https://invent.kde.org/frameworks/breeze-icons) | KDE | LGPL 3 or later | `assets/gamepads/host` |

Box art is not part of ReallyFriendlyEmulator. It is downloaded from [libretro-thumbnails](https://github.com/libretro-thumbnails/libretro-thumbnails), and belongs to the games' publishers.
The same goes for the badges of series on [RetroAchievements](https://retroachievements.org), whose colours the background takes.

## Menus, fonts and sounds

| What | By | Licence | Where |
|---|---|---|---|
| [materia-ui](https://github.com/bruceblay/materia-ui): style sheet, sprites and sounds | Bruce Blay | MIT (after Final Fantasy VII, which is Square Enix's) | `assets/materia-ui` |
| Reactor7 | Caveras | CC BY-NC-SA 3.0: **not for commercial use** | `assets/materia-ui/fonts` |
| Silkscreen, Press Start 2P | see `OFL.txt` | SIL OFL 1.1 | `assets/materia-ui/fonts` |
| [Audiowide](https://fonts.google.com/specimen/Audiowide): titles on labels | Brian J. Bonislawsky (Astigmatic) | SIL OFL 1.1 | `assets/home/fonts` |
| [PromptFont](https://github.com/Shinmera/promptfont): button symbols | Yukari "Shinmera" Hafner | SIL OFL 1.1 | `assets/gamepads/glyphs` |

## Shaders

From [libretro/glsl-shaders](https://github.com/libretro/glsl-shaders); each file names its author and licence. `newpixie-crt` is by Mattias Gustavsson,
adapted by hunterk. `crt-royale` is by TroggleMonkey (GPL), with presets from Bayless CDi. `sega-waves` is by nstbayless. In `assets/shaders`.

## Data

- [libretro-database](https://github.com/libretro/libretro-database), compiled from No-Intro, Redump, TOSEC and others: which game a file is
- [KANJIDIC2](https://www.edrdg.org/wiki/index.php/KANJIDIC_Project) by the Electronic Dictionary Research and Development Group (CC BY-SA 4.0): how kanji are read, to search for Japanese titles in romaji; `assets/readings`
- Cheat codes: [libretro-database](https://github.com/libretro/libretro-database) (`cht`), downloaded when first needed
- [Romhack Plaza](https://romhackplaza.org): hacks and translations, downloaded with the user's own API key; they belong to their authors
- [ScreenScraper](https://www.screenscraper.fr): game manuals, downloaded when asked for; they belong to their publishers. Its system numbers are as in [ES-DE](https://gitlab.com/es-de/emulationstation-de) (MIT)
- [RetroAchievements](https://retroachievements.org): hashes, and the hubs that series, licences and publishers come from
- [Sega Retro](https://segaretro.org): games for Sega's multitaps

## Libraries

[pinyin](https://github.com/mozillazg/rust-pinyin) (MIT): how hanzi are read.
[Qt 6](https://www.qt.io) (LGPL 3), [SDL 3](https://www.libsdl.org) (zlib), [Blitz](https://github.com/DioxusLabs/blitz) and
[Vello](https://github.com/linebender/vello) (MIT or Apache 2.0), [Symphonia](https://github.com/pdeljanov/Symphonia) (MPL 2.0),
[hayro](https://github.com/LaurenzV/hayro) (MIT or Apache 2.0). `cargo tree` lists all Rust crates.
[rcheevos](https://github.com/RetroAchievements/rcheevos) 12.5.0 (MIT, © 2018 RetroAchievements.org), in `vendor/rcheevos`. Achievements, their
badges and leaderboards come from [RetroAchievements](https://retroachievements.org) and its community.
The emulator cores, and the system files of Dolphin and PPSSPP, are downloaded from [libretro's buildbot](https://buildbot.libretro.com) and have their own licences.
