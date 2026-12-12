#!/usr/bin/env bash
# Tests for scripts/lib/sha256.sh and the scripts that source it.
#
# Each case runs the hashing code with a PATH holding only one of the two
# executables, as on a macOS PATH without sha256sum and on non-login Git Bash
# without shasum. The call sites are read out of the scripts themselves, so a
# call site that names one executable directly fails here.
#
# Run:  bash scripts/lib/sha256_tests.sh

set -uo pipefail

LIB_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SCRIPTS_DIR="$(dirname "$LIB_DIR")"

PASS=0
FAIL=0
fail() { printf '  FAIL: %s\n' "$1" >&2; FAIL=$((FAIL + 1)); }
ok()   { printf '  ok: %s\n' "$1";     PASS=$((PASS + 1)); }
expect_eq() {  # $1 = label, $2 = expected, $3 = actual
  if [ "$2" = "$3" ]; then ok "$1"; else fail "$1 (want '$2', got '$3')"; fi
}

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# sha256("abc"), FIPS 180-2 appendix B.1.
ABC=ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
fixtures="$tmp/mini/crates/engine/tests/fixtures/integration_cards"
mkdir -p "$fixtures"
printf 'abc' >"$fixtures/a.jsonl"

BASH_BIN="$(command -v bash)"
# Wrappers rather than symlinks: shasum is a Perl script on some hosts, and
# Windows symlinks need a privilege. Either real tool can back either name.
PATH="$PATH:/usr/bin/core_perl"
real="$(command -v sha256sum)" || real="$(command -v shasum) -a 256"
for name in sha256sum shasum; do
  mkdir -p "$tmp/only-$name"
  for tool in awk find sort; do
    printf '#!%s\nexec %s "$@"\n' "$BASH_BIN" "$(command -v "$tool")" >"$tmp/only-$name/$tool"
  done
done
printf '#!%s\nexec %s "$@"\n' "$BASH_BIN" "$real" >"$tmp/only-sha256sum/sha256sum"
printf '#!%s\n[ "$1 $2" = "-a 256" ] || exit 2\nshift 2\nexec %s "$@"\n' \
  "$BASH_BIN" "$real" >"$tmp/only-shasum/shasum"
chmod +x "$tmp"/only-*/*
mkdir "$tmp/neither"

# The production hashing code, verbatim.
grep '^DATA_HASH=' "$SCRIPTS_DIR/gen-card-data.sh" >"$tmp/generator.sh"
sed -n -e '/^sha256() {/,/^}/p' -e '/^fixture_snapshot() {/,/^}/p' \
  "$SCRIPTS_DIR/card-data-provenance.test.sh" >"$tmp/provenance.sh"

probe() {  # $1 = PATH directory, $2 = snippet
  ( cd "$tmp" && PATH="$1" tmpdir="$tmp" OUTPUT="$fixtures/a.jsonl" "$BASH_BIN" -c \
      "set -euo pipefail; source '$LIB_DIR/sha256.sh'; source generator.sh; source provenance.sh; $2" ) 2>&1
}

echo "sha256 tests"
for name in sha256sum shasum; do
  dir="$tmp/only-$name"
  expect_eq "only $name: generator hash" "${ABC:0:16}" "$(probe "$dir" 'echo "$DATA_HASH"')"
  expect_eq "only $name: provenance hash" "$ABC" "$(probe "$dir" 'sha256 "$OUTPUT"')"
  probe "$dir" 'fixture_snapshot "$tmpdir/snapshot"' >/dev/null
  expect_eq "only $name: fixture snapshot" "$ABC" "$(cut -d' ' -f1 "$tmp/snapshot" 2>/dev/null)"
  rm -f "$tmp/snapshot"
done

expect_eq "no SHA-256 tool stops at the source line" \
  "ERROR: neither sha256sum nor shasum is on PATH." "$(probe "$tmp/neither" 'true')"

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
