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
`~/.local/share/rfe-android-build/perl`. The APK is signed with
`~/.local/share/rfe-android-build/rfe.keystore`, made on the first build: keep it, as Android
installs an update only if its key is the same.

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

## Two screens

If Android has a display for presentations, as the AYN Thor's lower screen is, RfeActivity shows a
surface there, and rfe draws on it with the same OpenGL context. DS and 3DS games, whose cores put
one screen above the other, are split: the upper screen on the main display, the lower one on the
second, where touches are the stylus. Other games leave it black.

In the emulator a second display can be had with

    adb shell settings put global overlay_display_devices 1240x1080/240

and touched with `adb shell input -d 2 tap X Y`.

## Netplay
- Wi-Fi Direct: the host opens a group (WifiP2pManager, permission "nearby devices", up to Android 12 "location"). Others join with Android 10 or
  newer: Android itself lists the hosts and asks. Only the socket of netplay goes through that network (Near.java), so downloads still work.
- Direct USB: the PC is the host, and the phone its accessory (Android Open Accessory). Not tried on a real phone yet.
