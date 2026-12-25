#!/bin/bash
# Builds zanzodo. Every eighth time it first deletes what was built of zanzodo and gamechecker,
# whose old copies Cargo keeps. The libraries stay, as those take minutes to build.
# Usage: ./build.sh [cargo's arguments; "build" if none], for example ./build.sh test
#        ./build.sh texts    brings the translation files in assets/locale up to date with the code
cd "$(dirname "$0")" || exit 1
if [ "$1" = texts ]; then
    export ZANZODO_UPDATE_TEXTS=1
    set -- test -q files_have_all_texts
fi
# Builds since the last clean
count=target/builds-since-clean
builds=$(cat $count 2> /dev/null)
if (( builds >= 8 )); then
    if pgrep -x 'cargo|rustc' > /dev/null; then
        echo "build.sh: time to clean, but something else is building: next time then" >&2
    else
        echo "build.sh: cleaning first, as every eighth time" >&2
        cargo clean -p zanzodo -p gamechecker || exit
        builds=0
    fi
fi
cargo "${@:-build}"
result=$?
# Not before: Cargo marks target/ as a cache only if it creates it.
[ -d target ] && echo $(( builds + 1 )) > $count
exit $result
