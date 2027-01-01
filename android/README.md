# rfe for Android

An APK of rfe's big picture mode, for Android 8 and later on arm64 (and x86_64, for the emulator).
It is made for handhelds such as the AYN Thor, whose second screen it uses (below).

## Building

Needs the Android SDK (build-tools, platform 35 or later) and NDK, a JDK 17 or later, Rust from
rustup with the targets, and cargo-ndk:

    rustup target add aarch64-linux-android x86_64-linux-android
    cargo install cargo-ndk

Then

    android/build.sh                  # android/out/rfe.apk, release, arm64-v8a
    android/build.sh --debug x86_64   # for the emulator

`android/env.sh` says where the SDK and NDK are (`~/Android/Sdk` and its newest NDK unless
`ANDROID_HOME` and `ANDROID_NDK_HOME` say otherwise). OpenSSL is built from source and needs Perl's
FindBin, IPC::Cmd and Time::Piece; env.sh also finds them unpacked in
`~/.local/share/rfe-android-build/perl`.

The APK is signed with `rfe-android.keystore`, whose password is in `rfe-android.password`, both in `~/pastel/keys`
or `$RFE_KEYS`. Android installs an update only if its key is the same: without this one, everybody would have to
uninstall rfe first, and lose their saves. For a build of your own, with a key of your own:

    openssl rand -hex 24 > KEYS/rfe-android.password
    keytool -genkeypair -keystore KEYS/rfe-android.keystore -storepass:file KEYS/rfe-android.password \
        -alias rfe -keyalg EC -groupname secp256r1 -validity 10000 -dname "CN=rfe"

There is no Gradle: build.sh compiles the library with cargo-ndk (the `rfe_android` example in
Cargo.toml, which is main.rs as a library), SDL's Java sources from the sdl3-src crate with the few
classes here, and packs and signs them with the SDK's tools.

## How it works

- SDL's `SDLActivity` loads `librfe.so` and calls `SDL_main` (src/android.rs). SDL has the window,
  OpenGL ES, gamepads and sound; src/android.rs does what src/qt.cpp does on the desktop, for big
  picture mode only.
- The main screen and a game are a process each, as on the desktop. `Rfe` is the main screen's
  activity and stays; `RfeB`, in another process, is put in front of it for each game (`start_game`
  in src/android.rs). A socket between the two takes the place of what a process inherits on the
  desktop, the connection to the others in netplay included.
- Programs that only help rfe (core options, downloads) run `librfe_helper.so`, a little
  executable that loads librfe.so (helper.c).
- Cores come from libretro's buildbot for Android, as RetroArch's do, and are checked against
  libretro's signatures (src/coresig.rs) before they are kept, read-only.
- FTP and FTPS libraries use curl, as on the desktop.
- SFTP libraries use libssh2 for the connection (src/remote_ssh2.rs), with what is in `~/.ssh`
  in the app's files (`files/.ssh`): `config`, `known_hosts`, and the keys named by `IdentityFile`,
  or else `id_ed25519`, `id_ecdsa` and `id_rsa`. The app makes no key of its own. A password
  saved for the server is tried after the keys.
- Its files are in its data folder: `files/config/rfe` (settings, cores, saves), `files/cache/rfe`
  and `files/data/rfe`.

## Which way up

The menus are as the device is held, unless Android's auto-rotate is off, and are laid out anew for an
upright screen (`menu::unit`). A game whose picture is wider than high turns the screen on its side, and
over with the device even if auto-rotate is off; others stay as the menus are (`turn` in RfeActivity).
Devices with a second screen follow only Android's own settings, as the AYN Thor is always held the same.

Settings > User Interface > Screen orientation keeps it one way for all of these. RfeActivity keeps that itself, so
that a game begins the right way up.

## Games folders on the device

"Add a folder" opens Android's own picker (Folders.java). What that gives can only be read through Android, but rfe and
the cores need files, so the folder's path is found from it. Reading there takes the permission "All files access"
(up to Android 10 "storage"), which rfe asks for after the first folder. Folders in the cloud or in other apps have no
path and are refused. Where Android has no picker, rfe's own is used.

## Buttons on the screen

Without a gamepad and without a keyboard that has letters, there is a gamepad on the touch screen
(src/touchpad.rs): below everything if the screen is upright, else on both sides. In the menus it has
only what those use; in a game it has the buttons of the emulated pad, about where they are on it, and
one for the pause menu. The rest of rfe takes it for a gamepad like any (`Kind::Touch`), as src/android.rs
attaches a virtual one to SDL. A gamepad or a keyboard that is connected later replaces it: then the
pause menu opens, and Gamepads there lets the player join with that.
The HTTP gamepad (src/webpad.rs), a page that rfe serves for other devices' browsers, uses the same layouts.
rfe does not serve it on Android yet.
To see all of its layouts: `RFE_TOUCHPADS=FOLDER cargo test touchpad::tests::show_all -- --ignored`

## Releases and updates

`./release.sh VERSION NOTES` in the folder above builds a release, and with `--publish` puts it on GitHub, as a release
of this repository. The version is the one in Cargo.toml; Android's version code comes from it.

A release has the APK and the program for a PC with Linux. `version.json` names the newest version, where both files are,
with their SHA-256, and what is new, and is signed with `rfe-update.pem` (beside the APK's key). rfe has the public half
(src/releases.rs) and reads that file from the branch `stable` on GitHub when it starts, but not again within 5 minutes,
and with "Check now". It is committed to `main` and pushed to `stable` once the files are there; with `--alpha` instead of
`--publish` it stays in `main` only. `streams` in it says where rfe looks the next time, if that ever changes.

- On Android it offers a newer one on the main screen (src/qt/releases.rs). With "Install automatically", which is off
  at first, it downloads it, and installs it on the next start. Android installs the APK (Updater.java), asking for
  permission the first time.
- On a PC it downloads it, and on the next start puts it in its own place, if it runs there, and starts it. It does so
  only if it may write to its folder, was not built from source there (Cargo's `target`), and no other rfe is running.

To try it, serve a signed `version.json` whose addresses are on that server too, and

    adb reverse tcp:8000 tcp:8000
    adb shell setprop debug.rfe.releases http://127.0.0.1:8000/version.json

## Two screens

If Android has a display for presentations, as the AYN Thor's lower screen is, RfeActivity shows a
surface there, and rfe draws on it with the same OpenGL context. DS and 3DS games, whose cores put
one screen above the other, are split (src/dual.rs): the upper screen on the larger display, the lower one on the
other, and touches are the stylus on either. With another layout than "Automatic" both are on the
main display, and the second is black, as it is with other games. A television that is plugged in is
left alone (`secondScreen`): Android shows a copy of the main display there.

AYN's Android covers both screens with noise against burn-in when for 30 s nothing was drawn with more than 15 pictures
per second. The menus draw only what changes, so on these devices a still one is drawn again for a moment every 15 s, for
up to 10 minutes (`keep_uncovered` in src/android.rs). `RFE_AYN=1` does so elsewhere.

In the emulator a second display can be had with

    adb shell settings put global overlay_display_devices 1240x1080/240

and touched with `adb shell input -d 2 tap X Y`.

## Netplay
- Wi-Fi Direct: the host opens a group (WifiP2pManager, permission "nearby devices", up to Android 12 "location"), and calls its network after what
  Wi-Fi Direct calls the device. Others with Android 10 or newer see that name and join the group (`meet` in Near.java). It is a local network to
  Android, so this also works beside a VPN such as Tailscale. A PC's network is not a real group: Android itself lists those and asks (`join`), only the
  socket of netplay goes through it, so downloads still work, and Android forbids that while there is a VPN that cannot be bypassed. rfe says so then.
- Direct USB: for USB, one device is always the host and the other its accessory (Android Open Accessory); a PC is always the first. Which of them
  hosts the game does not depend on that: `cable` in near/android.rs is the same for `host` and `join`.
