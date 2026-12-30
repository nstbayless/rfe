#!/bin/bash
# Fetches what libretro's server says of its cores into info.zip and lists.json: what rfe goes by until it has asked itself.
cd "$(dirname "$0")" || exit 1
server=https://buildbot.libretro.com
curl -sfL -o info.zip.new $server/assets/frontend/info.zip && mv info.zip.new info.zip || exit 1
{
    echo "{"
    comma=
    for place in android/latest/arm64-v8a android/latest/x86_64 linux/x86_64/latest linux/x86/latest linux/aarch64/latest linux/armhf/latest; do
        list=$(curl -sfL $server/nightly/$place/.index-extended) || exit 1
        printf '%s"%s": "%s"' "$comma" $place "$(awk '{print $1, $NF}' <<< "$list" | sort -k 2 | tr '\n' ' ')"
        comma=$',\n'
    done
    printf '\n}\n'
} > lists.json.new && mv lists.json.new lists.json
