#!/bin/bash
# Builds the Android app, android/out/rfe.apk, with the SDK's own tools: no Gradle.
# Usage: android/build.sh [--debug] [ABI...]   ABIs: arm64-v8a (the default: AYN Thor and other
#        handhelds), x86_64 (the emulator)
# Needs: the Android SDK with build-tools and a platform, the NDK, a JDK, rustup with the Android
# targets, cargo-ndk. See android/README.md.
set -euo pipefail
cd "$(dirname "$0")/.."
. android/env.sh

profile=release
abis=()
for arg in "$@"; do
    case "$arg" in
        --debug) profile=debug ;;
        arm64-v8a|x86_64) abis+=("$arg") ;;
        *) echo "android/build.sh: unknown argument $arg" >&2; exit 2 ;;
    esac
done
[ ${#abis[@]} -gt 0 ] || abis=(arm64-v8a)

platform=$(ls -d "$ANDROID_HOME"/platforms/android-* | sort -V | tail -1)
tools=$(ls -d "$ANDROID_HOME"/build-tools/* | sort -V | tail -1)
ndk_bin="$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin"
min_sdk=26
out=android/out
work=$out/work
rm -rf "$work"
mkdir -p "$work/lib" "$work/classes"

# rfe itself, and its helper program, for each ABI
for abi in "${abis[@]}"; do
    case "$abi" in
        arm64-v8a) triple=aarch64-linux-android ;;
        x86_64) triple=x86_64-linux-android ;;
    esac
    flags=(); [ $profile = release ] && flags+=(--release)
    cargo ndk -t "$abi" -P $min_sdk build --example rfe_android --features android "${flags[@]}"
    mkdir -p "$work/lib/$abi"
    "$ndk_bin/llvm-strip" --strip-unneeded -o "$work/lib/$abi/librfe.so" "target/$triple/$profile/examples/librfe_android.so"
    "$ndk_bin/clang" --target=$triple$min_sdk -O2 -fPIE -pie -Wall -o "$work/lib/$abi/librfe_helper.so" android/helper.c
    "$ndk_bin/llvm-strip" "$work/lib/$abi/librfe_helper.so"
done

# SDL's Java half, from the same source as its C half that sdl3-sys built
sdl=$(cargo metadata --format-version 1 --filter-platform aarch64-linux-android 2>/dev/null \
    | python3 -c 'import json,sys; print(next(p["manifest_path"] for p in json.load(sys.stdin)["packages"] if p["name"] == "sdl3-src"))')
sdl_java="$(dirname "$sdl")/SDL/android-project/app/src/main/java"

# Resources and the manifest, then the code
"$tools/aapt2" compile --dir android/res -o "$work/res.zip"
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
IFS=. read -r major minor patch <<< "$version"
code=$((major * 1000000 + minor * 1000 + patch))
debuggable=(); [ $profile = debug ] && debuggable+=(--debug-mode)
"$tools/aapt2" link -o "$work/unsigned.apk" -I "$platform/android.jar" --manifest android/AndroidManifest.xml \
    --min-sdk-version $min_sdk --version-name "$version" --version-code $code "${debuggable[@]}" "$work/res.zip"
find "$sdl_java" android/java -name '*.java' > "$work/sources"
javac -nowarn -Xlint:-options --release 17 -classpath "$platform/android.jar" -d "$work/classes" @"$work/sources" 2>&1 \
    | grep -v -E '^Note: |uses or overrides a deprecated|unchecked or unsafe' || true
"$tools/d8" --release --min-api $min_sdk --lib "$platform/android.jar" --output "$work" $(find "$work/classes" -name '*.class')
(cd "$work" && zip -q -r unsigned.apk classes.dex lib)

# Always signed with the same key, or it would not install over the app: Android refuses an update
# signed with another. No key is made here, as nobody would notice that it is another one.
keys="${RFE_KEYS:-$HOME/pastel/keys}"
if [ ! -f "$keys/rfe-android.keystore" ] || [ ! -f "$keys/rfe-android.password" ]; then
    echo "android/build.sh: rfe-android.keystore and rfe-android.password are not in $keys (see android/README.md)" >&2
    exit 1
fi
"$tools/zipalign" -f -P 16 4 "$work/unsigned.apk" "$work/aligned.apk"
"$tools/apksigner" sign --ks "$keys/rfe-android.keystore" --ks-pass "file:$keys/rfe-android.password" --ks-key-alias rfe --out "$out/rfe.apk" "$work/aligned.apk"
rm -f "$out/rfe.apk.idsig"
echo "android/build.sh: $out/rfe.apk ($(du -h "$out/rfe.apk" | cut -f1); ${abis[*]}; $profile)"
