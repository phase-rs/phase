#!/bin/bash
# Runs one test with its own coverage profile and keeps only the set of regions it reached.
case " $* " in *" --exact "*) ;; *) exec "$@" ;; esac
name=""; for a in "$@"; do case "$a" in --*|/*) ;; *) name="$a" ;; esac; done
f=$(mktemp -d /mnt/prof.XXXXXX 2>/dev/null || mktemp -d)
LLVM_PROFILE_FILE="$f/t.profraw" "$@"; rc=$?
tools=$(dirname "$(find "$(rustc --print sysroot)" -name llvm-profdata | head -1)")
"$tools/llvm-profdata" merge -sparse "$f"/*.profraw -o "$f/t.profdata" && rm -f "$f"/*.profraw
"$tools/llvm-profdata" show --all-functions --counts "$f/t.profdata" | python3 "$GITHUB_WORKSPACE/.github/exp/regions.py" "/tmp/regions/${name//::/__}.gz"
rm -rf "$f"; exit $rc
