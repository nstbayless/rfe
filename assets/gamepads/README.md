# Pictures of gamepads

All but two of these come from others.

## emulated/

Outlines from RetroArch's "monochrome" menu icons,
[libretro/retroarch-assets](https://github.com/libretro/retroarch-assets) `src/xmb/monochrome`, by the
libretro team and contributors, [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
Changed: turned into plain paths of one size, to be drawn as lines instead of filled shapes.

Two are exceptions, drawn for rfe in the same style after public domain photos by Evan-Amos:

- `megadrive6`: [Sega-Genesis-6But-Cont.jpg](https://commons.wikimedia.org/wiki/File:Sega-Genesis-6But-Cont.jpg)
- `paddle`: [Atari-2600-Paddle-Controller-FR.jpg](https://commons.wikimedia.org/wiki/File:Atari-2600-Paddle-Controller-FR.jpg)

`a2600auto` is RetroArch's `a2600` beside `paddle`. `wiimote` and `wiisideways` are cut out of its `wii`.

`classicpro`: `Nintendo - Wii [Controller]` from `xmb/daite` of the same repository and licence. Changed: traced.

The comment in each says where its buttons are, for the input test; see `Spot` in `src/stage.rs`.

## host/

- `switchpro`, `steam`, `steamdeck`, `xbox360`, `xboxone`, `ps4`, `ps5`, `joyconpair`, `joyconleft`,
  `joyconright`, `usb`: [AL2009man/Gamepad-Asset-Pack](https://github.com/AL2009man/Gamepad-Asset-Pack)
  (commit a6d1113), MIT, see `host/LICENSE-Gamepad-Asset-Pack`. Its author advises against commercial
  use. Changed: made into PNGs; the single Joy-Cons are cut out of the pair and turned, `usb` is cut
  out of a connector, the Deck's screen has another colour, `ps4` and `steamdeck` have a grey edge.
- `nes`, `snes`, `n64`, `gamecube`, `wii`, `genesis`, `saturn`, `dreamcast`, `xbox`, `ps1`, `ps2`, `ps3`,
  `standard`, `bluetooth`: RetroArch's icons,
  as above, from `src/xmb/retrosystem` and `src/xmb/monochrome`, CC BY 4.0. Changed: made into PNGs;
  `genesis`, `saturn`, `xbox`, `ps2` and `ps3` have a grey edge.
- `steam2`: `controller_steam_new` from [Kenney's Input Prompts](https://kenney.nl/assets/input-prompts) 1.5A, CC0
  (by way of [a mirror](https://github.com/Maaack/Kenney-Input-Prompts), commit 68c6f1b). Changed: made
  into a PNG, dark with a grey edge.
- `steaminput`: `steam` from [Simple Icons](https://github.com/simple-icons/simple-icons), CC0. The logo is Valve's
  trademark. Changed: made into a white PNG.
- `8bitdomicro`: [8BitDo Micro.jpg](https://commons.wikimedia.org/wiki/File:8BitDo_Micro.jpg) by NegiEion,
  [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). Changed: cut out, made brighter and into a PNG.
- `touch`: rfe's own, with `touch_app` from Google's [Material icons](https://fonts.google.com/icons), Apache 2.0
- `keyboard`: `input-keyboard` from KDE's [Breeze icons](https://invent.kde.org/frameworks/breeze-icons),
  LGPL 3 or later. Changed: made into a PNG.

## glyphs/

[PromptFont](https://github.com/Shinmera/promptfont) 1.10 by Yukari "Shinmera" Hafner,
SIL Open Font License 1.1, see `glyphs/LICENSE.txt`. Unchanged.

`kenney.ttf`: D-pads that are not PlayStation's, and buttons of Steam's and the Xbox 360's gamepads, from the
fonts in [Kenney's Input Prompts](https://kenney.nl/assets/input-prompts) 1.5A, CC0 (by way of
[a mirror](https://github.com/Maaack/Kenney-Input-Prompts), commit 68c6f1b). Changed: put into one font, with
other character codes (from U+F100), and in PromptFont's size. OK (U+F130) and the arrow back (U+F131), for
touch screens, and the stylus that moves left, right, up and down (U+F138 to U+F13B) are rfe's own.

# mappings.json

What the buttons of each gamepad do. `mappings.json` here is built into rfe. Your own goes to
`~/.config/rfe/mappings.json` (`$XDG_CONFIG_HOME`), has the same format, and only needs what you
want different. It is read when rfe starts and each time the gamepad screen opens; mistakes in it
are shown there.
`rfe --mappings` prints everything as it is now, to copy from.

```json
{
  "gamepads": {
    "n64": {
      "ui": { "confirm": ["A"], "finish": ["Start"], "cancel": ["B"], "alt": ["Z"] },
      "mappings": {
        "megadrive, saturn": [
          { "name": "grid", "buttons": { "A": "A", "B": "C down", "C": "C right", "X": "B", "Y": "C left", "Z": "C up" } },
          "transposed"
        ]
      }
    },
    "ps5": { "base": "xbox360" },
    "2dc8:3019": { "base": "n64" }
  }
}
```

**Gamepads:** `standard`, `xbox`, `xbox360`, `xboxone`, `ps1`, `ps2`, `ps3`, `ps4`, `ps5`,
`switchpro`, `joyconleft`, `joyconright`, `joyconpair`, `gamecube`, `steam`, `steamdeck`, `nes`,
`snes`, `n64`, `wii`, `wiinunchuk`, `wiiclassic`, `wiiupro`, `genesis`, `genesis3`, `saturn`,
`dreamcast`, or a device's USB vendor and product number, like `2dc8:3019`. With a number, `base`
also says what kind of gamepad it is, from when it is next plugged in or rfe started.

**base:** the gamepad to copy everything from that is not said here. Between gamepads with different
letters or shapes, a copied button is the one in the same *place*: Xbox's `A` is a PS5's `Cross`.

**ui:** rfe's own menus. `confirm`, `cancel`, `finish` (done customizing or
typing; anywhere else the same as `confirm`), `delete` (optional; without it, `alt` deletes; opens the settings on the main screen, where `alt` then searches) and `alt` (customize; held with Start for 5 seconds,
the pause menu, for which Select goes before the others), and if needed `up`, `down`, `left`, `right`. `scroll up` and `scroll down`, by default the right stick,
move a text that is beside a list; on gamepads without them, `alt` is held and `up` and `down` do it. The first of each is the one shown.

**mappings:** for each system (or several, with commas; `*` is all others) the list to choose from. The
first is the default. `wiisideways` is a Wii Remote held sideways, `wiinunchuk` one with a Nunchuk, `wiiclassic` a Classic Controller. `megadrive3` is for 3-button pads on Mega Drive, Sega CD and 32X; without it they
use the system's list. Each is one of these:

- `{ "name", "buttons", "warning" }`. `buttons` has the emulated button first and yours second. Of a
  list, the first that the gamepad has and that is still free is used. `null` is nothing. Whole
  crosses and sticks work too: `"C": "Right stick"`. Buttons left out are filled in, and if both
  shoulder buttons do something and neither trigger does, the triggers do the same as those. `warning` is an
  additional one of your own; most are found by themselves.
  `also` has what does the same besides: `"also": { "C left": "top" }` leaves C left on the stick, too.
  With `"rest": "nominal"`, what is left out goes by the letters first; without letters it is called "standard".
  With `"needs": ["L2", "R2"]`, it is only for gamepads that have all of these places, and those do not
  get the ones without `needs`.
  With `"letters": "xbox"`, a gamepad with Nintendo's letters has it last and as "transposed".
  With `"for": "nintendo"`, only gamepads with Nintendo's letters have it, and with `"for": "xbox"` only all others.
  With `"confirm": "right"`, a PlayStation gamepad begins with it if Circle confirms in rfe's menus, and with `"bottom"` if
  Cross does, wherever it is in the list. That is "PlayStation gamepad confirm" in the settings, which `ui` in your own file goes before.
- `"nominal"`: by the letters on the buttons. `"positional"` or `"standard"`: by place.
  `"transposed"`: by place, but with bottom and right, and left and top, swapped.
- On a DS or 3DS each of them is there once more as "… (touch)": L2 and R2 are L and R too, and a click on the right stick, which
  moves the stylus, touches. On Android those come first.
- `"automatic"`: nominal and positional if both have an A and a B, otherwise standard and transposed.

**positions:** only for gamepads unlike others: which button counts as `bottom`, `right`, `left`,
`top`, `L1`, `R1`, `L2`, `R2`, `L3`, `R3`, `select`, `start`, `D-pad up` and so on.

**Buttons** go by what is printed on them, by one of those places, or by SDL's number for them
(0 bottom, 1 right, 2 left, 3 top, 4 back, 5 guide, 6 start, 7 and 8 stick clicks, 9 and 10 shoulders,
11 to 14 D-pad).

A layout changed in the gamepad screen, where a button can also have several of yours, is kept in `layouts.json` and goes before all of this.
