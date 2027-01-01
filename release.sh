#!/bin/bash
# Makes a release: the Android app, and the program for a PC with Linux. The rfe that people have then finds it.
# Usage: ./release.sh [--publish | --alpha] VERSION NOTES
#   VERSION    such as 0.2.0; written to Cargo.toml and committed if it is another one there
#   NOTES      a file that says what is new, as plain text: the users see it
#   --publish  also push, and put it on GitHub, for everybody. Needs `gh auth login`. Without it
#              everything is only made, in target/release-VERSION
#   --alpha    the same, but only for who follows the stream alpha
# rfe reads version.json: the one in the branch `stable`, or for alpha the one in `main`. It is pushed last.
# The program for Linux needs the OpenSSL of where it is built, or a newer one: so build it where that is old (3.0).
# RFE_APK=FILE takes an APK that android/build.sh made elsewhere, of the same commit.
# The keys are in ~/pastel/keys, or $RFE_KEYS: see android/README.md.
set -euo pipefail
cd "$(dirname "$0")"
repo=nstbayless/rfe
keys="${RFE_KEYS:-$HOME/pastel/keys}"
export RFE_KEYS="$keys"
die() { echo "release.sh: $1" >&2; exit 1; }

publish=
case "${1:-}" in
    --publish) publish=stable; shift ;;
    --alpha) publish=alpha; shift ;;
esac
[ $# = 2 ] || die "usage: ./release.sh [--publish | --alpha] VERSION NOTES"
version=$1 notes=$2
[[ $version =~ ^(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})\.(0|[1-9][0-9]{0,2})$ ]] || die "$version is no version such as 0.2.0"
[ -s "$notes" ] || die "$notes is not there or empty"
[ "$(wc -c < "$notes")" -le 1000 ] || die "$notes is longer than 1000 bytes: it has to fit on a small screen"
[ -f "$keys/rfe-update.pem" ] || die "rfe-update.pem is not in $keys"
[ "$(git branch --show-current)" = main ] || die "this is not the branch main"
[ -z "$(git status --porcelain --untracked-files=no)" ] || die "there are changes that are not committed"
notes=$(realpath "$notes")

if [ $publish ]; then
    gh auth status > /dev/null 2>&1 || die "GitHub does not know who you are: gh auth login"
    [ "$(gh repo view $repo --json visibility -q .visibility)" = PUBLIC ] || die "$repo is not there or not public"
    ! gh release view "v$version" --repo $repo > /dev/null 2>&1 || die "$version was released already"
fi

old=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
if [ "$old" != "$version" ]; then
    [ "$(printf '%s\n%s\n' "$old" "$version" | sort -V | tail -1)" = "$version" ] || die "$version is older than $old"
    sed -i "0,/^version = \"$old\"$/s//version = \"$version\"/" Cargo.toml
    cargo update --offline --quiet --package rfe
    git commit --quiet -m "Version $version" Cargo.toml Cargo.lock
    echo "release.sh: committed as version $version"
fi

[ "${RFE_APK:-}" ] || android/build.sh
cargo build --release
! grep -qaE 'OPENSSL_3\.[1-9]' target/release/rfe || die "the program would not start where OpenSSL is 3.0, such as on Ubuntu 24.04: build it on such a system"
out=target/release-$version
rm -rf "$out"
mkdir -p "$out"
cp "${RFE_APK:-android/out/rfe.apk}" "$out/rfe-$version.apk"
strip -o "$out/rfe-$version-linux-x86_64" target/release/rfe
python3 - "$out" "$version" "$notes" "$keys/rfe-update.pem" "$repo" <<'END'
import datetime, hashlib, json, subprocess, sys
out, version, notes, key, repo = sys.argv[1:]
files = {"linux-x86": f"rfe-{version}-linux-x86_64", "apk-arm64": f"rfe-{version}.apk"}
def about(name):
    data = open(f"{out}/{name}", "rb").read()
    return {"size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
says = {
    "version": version,
    "timestamp": datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%d %H:%M:%S"),
    "streams": {stream: [f"https://raw.githubusercontent.com/{repo}/{branch}/version.json"] for stream, branch in [("stable", "stable"), ("alpha", "main")]},
    "release": {platform: f"https://github.com/{repo}/releases/download/v{version}/{name}" for platform, name in files.items()},
    "files": {platform: about(name) for platform, name in files.items()},
    "notes": open(notes, encoding="utf-8").read().strip(),
}
# As src/releases.rs writes it
signed = json.dumps(says, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
says["signature"] = subprocess.run(["openssl", "dgst", "-sha256", "-sign", key], input=signed.encode(), stdout=subprocess.PIPE, check=True).stdout.hex()
with open(f"{out}/version.json", "w", encoding="utf-8") as f:
    f.write(json.dumps(says, ensure_ascii=False, indent=2) + "\n")
END
# As rfe itself would
RFE_RELEASE="$PWD/$out" cargo test --quiet real_release -- --ignored

if [ ! $publish ]; then
    echo "release.sh: $out is ready, and not published"
    exit
fi
git push --quiet origin main
# It may be there from an attempt that failed below.
[ "$(git rev-parse -q --verify "v$version")" = "$(git rev-parse HEAD)" ] || git tag "v$version"
git push --quiet origin "v$version"
kind=--latest
[ $publish = alpha ] && kind=--prerelease
gh release create "v$version" --repo $repo --title "ReallyFriendlyEmulator $version" --notes-file "$notes" $kind "$out/rfe-$version.apk" "$out/rfe-$version-linux-x86_64"
# Only now does any rfe hear of it.
cp "$out/version.json" version.json
git add version.json
git commit --quiet -m "version.json: $version" version.json
git push --quiet origin main
[ $publish = alpha ] || git push --quiet origin main:stable
