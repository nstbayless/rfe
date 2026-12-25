gamechecker-bundle.xz: the game databases zanzodo falls back on when it has not downloaded its own
(`zanzodo --update-databases`), built into the program; see src/databases.rs. Made with

    gamechecker --write-bundle assets/databases/gamechecker-bundle.xz

from downloaded copies. It holds libretro-database's records of the consoles gamechecker knows
(no arcade sets; CRC32s, serials and a few details only), RetroAchievements' hash list and its hubs.

Its data comes from libretro-database (https://github.com/libretro/libretro-database), itself
compiled from No-Intro, Redump, TOSEC and others, and from RetroAchievements
(https://retroachievements.org). Check their terms before giving zanzodo out with this file.
