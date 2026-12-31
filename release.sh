#!/bin/bash
# Makes a release: the Android app, and the program for a PC with Linux. The rfe that people have then finds it.
# Usage: ./release.sh [--publish] VERSION NOTES
#   VERSION    such as 0.2.0; written to Cargo.toml and committed if it is another one there
#   NOTES      a file that says what is new, as plain text: the users see it
#   --publish  also push, and put it on GitHub, for everybody. Needs `gh auth login`. Without it
#              everything is only made, in target/release-VERSION
# The keys are in ~/pastel/keys, or $RFE_KEYS: see android/README.md.
set -euo pipefail
cd "$(dirname "$0")"
repo=nstbayless/rfe-releases
keys="${RFE_KEYS:-$HOME/pastel/keys}"
export RFE_KEYS="$keys"
die() { echo "release.sh: $1" >&2; exit 1; }

publish=
[ "${1:-}" = --publish ] && { publish=1; shift; }
[ $# = 2 ] || die "usage: ./release.sh [--publish] VERSION NOTES"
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

android/build.sh
cargo build --release
out=target/release-$version
rm -rf "$out"
mkdir -p "$out"
cp android/out/rfe.apk "$out/rfe-$version.apk"
strip -o "$out/rfe-$version-linux-x86_64" target/release/rfe
python3 - "$out" "$version" "$notes" "$keys/rfe-update.pem" <<'END'
import hashlib, json, subprocess, sys
out, version, notes, key = sys.argv[1:]
def file(name):
    data = open(f"{out}/{name}", "rb").read()
    return {"name": name, "size": len(data), "sha256": hashlib.sha256(data).hexdigest()}
signed = json.dumps({
    "version": version, "notes": open(notes, encoding="utf-8").read().strip(),
    "files": {"android": file(f"rfe-{version}.apk"), "linux-x86_64": file(f"rfe-{version}-linux-x86_64")},
}, ensure_ascii=False)
signature = subprocess.run(["openssl", "dgst", "-sha256", "-sign", key], input=signed.encode(), stdout=subprocess.PIPE, check=True).stdout
json.dump({"signed": signed, "signature": signature.hex()}, open(f"{out}/update.json", "w", encoding="utf-8"), ensure_ascii=False)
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
# They are only seen once all files are there.
gh release create "v$version" --repo $repo --title "ReallyFriendlyEmulator $version" --notes-file "$notes" --latest "$out/rfe-$version.apk" "$out/rfe-$version-linux-x86_64" "$out/update.json"
