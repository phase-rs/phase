#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ORACLE_GEN_BIN="${ORACLE_GEN_BIN:-$ROOT_DIR/target/tool/oracle-gen}"
COVERAGE_REPORT_BIN="${COVERAGE_REPORT_BIN:-$ROOT_DIR/target/tool/coverage-report}"
FIXTURE="$ROOT_DIR/data/mtgjson/test_fixture.json"

if [[ ! -x "$ORACLE_GEN_BIN" || ! -x "$COVERAGE_REPORT_BIN" ]]; then
  echo "Build oracle-gen and coverage-report before running this test." >&2
  exit 2
fi

tmpdir="$(mktemp -d)"
trap 'rm -rf "$tmpdir"' EXIT

mkdir -p "$tmpdir/default/data/mtgjson"
cp "$FIXTURE" "$tmpdir/default/data/mtgjson/AtomicCards.json"

# B is a valid corpus with different bytes and a different generated export.
jq '.data["Lightning Bolt"][0].manaCost = "{1}{R}"' "$FIXTURE" >"$tmpdir/corpus-b.json"

sha256() {
  shasum -a 256 "$1" | awk '{print $1}'
}

hash_a="$(sha256 "$tmpdir/default/data/mtgjson/AtomicCards.json")"
hash_b="$(sha256 "$tmpdir/corpus-b.json")"
[[ "$hash_a" != "$hash_b" ]]

# H: an explicit --mtgjson override wins over the default data-root input.
mkdir -p "$tmpdir/override"
"$ORACLE_GEN_BIN" "$tmpdir/default/data" \
  --mtgjson "$tmpdir/corpus-b.json" \
  --output "$tmpdir/override/card-data.json" \
  --provenance-out "$tmpdir/override/card-data.provenance.json" \
  --names-out "$tmpdir/override/card-names.json" >/dev/null
[[ "$(jq -r '.source_corpus_sha256' "$tmpdir/override/card-data.provenance.json")" == "$hash_b" ]]
[[ "$(jq -r '.source_corpus_sha256' "$tmpdir/override/card-data.provenance.json")" != "$hash_a" ]]
[[ "$(jq -r '.card_data_sha256' "$tmpdir/override/card-data.provenance.json")" == "$(sha256 "$tmpdir/override/card-data.json")" ]]

# K: the default path still records the exact AtomicCards.json bytes.
mkdir -p "$tmpdir/default/output"
"$ORACLE_GEN_BIN" "$tmpdir/default/data" \
  --output "$tmpdir/default/output/card-data.json" \
  --provenance-out "$tmpdir/default/output/card-data.provenance.json" >/dev/null
[[ "$(jq -r '.source_corpus_sha256' "$tmpdir/default/output/card-data.provenance.json")" == "$hash_a" ]]

# I: replacing the nearby default corpus after generation cannot change the
# source identity emitted from the override provenance.
mkdir -p "$tmpdir/identity/data/mtgjson"
cp "$tmpdir/override/card-data.json" "$tmpdir/identity/data/card-data.json"
cp "$tmpdir/override/card-data.provenance.json" \
  "$tmpdir/identity/data/card-data.provenance.json"
cp "$tmpdir/default/data/mtgjson/AtomicCards.json" \
  "$tmpdir/identity/data/mtgjson/AtomicCards.json"
"$COVERAGE_REPORT_BIN" "$tmpdir/identity/data" --brief >"$tmpdir/identity/coverage.json"
[[ "$(jq -r '.source_corpus_hash' "$tmpdir/identity/coverage.json")" == "$hash_b" ]]

# Output/provenance destinations must be distinct before either file is written.
mkdir -p "$tmpdir/collision/relative"
printf 'sentinel\n' >"$tmpdir/collision/card-data.json"
if "$ORACLE_GEN_BIN" "$tmpdir/default/data" \
  --mtgjson "$tmpdir/corpus-b.json" \
  --output "$tmpdir/collision/card-data.json" \
  --provenance-out "$tmpdir/collision/card-data.json" \
  >"$tmpdir/collision/literal.out" 2>"$tmpdir/collision/literal.err"; then
  echo "expected literal output/provenance collision to fail" >&2
  exit 1
fi
grep -Fq -- '--output and --provenance-out must be different paths' \
  "$tmpdir/collision/literal.err"
[[ "$(cat "$tmpdir/collision/card-data.json")" == 'sentinel' ]]

if "$ORACLE_GEN_BIN" "$tmpdir/default/data" \
  --mtgjson "$tmpdir/corpus-b.json" \
  --output "$tmpdir/collision/relative/card-data.json" \
  --provenance-out "$tmpdir/collision/relative/./card-data.json" \
  >"$tmpdir/collision/relative.out" 2>"$tmpdir/collision/relative.err"; then
  echo "expected relative output/provenance collision to fail" >&2
  exit 1
fi
grep -Fq -- '--output and --provenance-out must be different paths' \
  "$tmpdir/collision/relative.err"
[[ ! -e "$tmpdir/collision/relative/card-data.json" ]]

# Only meaningful when a real symlink exists: MSYS `ln -s` may silently copy.
if ln -s relative "$tmpdir/collision/alias" 2>/dev/null \
  && [[ -L "$tmpdir/collision/alias" ]]; then
  if "$ORACLE_GEN_BIN" "$tmpdir/default/data" \
    --mtgjson "$tmpdir/corpus-b.json" \
    --output "$tmpdir/collision/relative/card-data-symlink.json" \
    --provenance-out "$tmpdir/collision/alias/card-data-symlink.json" \
    >"$tmpdir/collision/symlink.out" 2>"$tmpdir/collision/symlink.err"; then
    echo "expected symlink-equivalent output/provenance collision to fail" >&2
    exit 1
  fi
  grep -Fq -- '--output and --provenance-out must be different paths' \
    "$tmpdir/collision/symlink.err"
  [[ ! -e "$tmpdir/collision/relative/card-data-symlink.json" ]]
fi

# J: a valid replacement card-data export with the old provenance is rejected.
if cmp -s "$tmpdir/override/card-data.json" "$tmpdir/default/output/card-data.json"; then
  echo "fixture mutation did not change generated card-data bytes" >&2
  exit 1
fi
cp "$tmpdir/default/output/card-data.json" "$tmpdir/identity/data/card-data.json"
if "$COVERAGE_REPORT_BIN" "$tmpdir/identity/data" --brief \
  >"$tmpdir/j.out" 2>"$tmpdir/j.err"; then
  echo "expected card-data provenance mismatch to fail" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/j.err"

# Missing provenance is a separate fail-closed error, not a fallback to the
# nearby AtomicCards.json.
cp "$tmpdir/override/card-data.json" "$tmpdir/identity/data/card-data.json"
rm "$tmpdir/identity/data/card-data.provenance.json"
if "$COVERAGE_REPORT_BIN" "$tmpdir/identity/data" --brief \
  >"$tmpdir/missing.out" 2>"$tmpdir/missing.err"; then
  echo "expected missing card-data provenance to fail" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISSING' "$tmpdir/missing.err"

# L: a filtered export is not a complete catalog, so it cannot carry
# provenance. Requesting both fails before either file is written.
mkdir -p "$tmpdir/filtered"
set +e
"$ORACLE_GEN_BIN" "$tmpdir/default/data" \
  --filter "lightning bolt" \
  --output "$tmpdir/filtered/card-data.json" \
  --provenance-out "$tmpdir/filtered/card-data.provenance.json" \
  >"$tmpdir/filtered/combo.out" 2>"$tmpdir/filtered/combo.err"
combo_code=$?
set -e
[[ "$combo_code" == 2 ]]
grep -Fq -- '--filter and --provenance-out are mutually exclusive' \
  "$tmpdir/filtered/combo.err"
[[ ! -e "$tmpdir/filtered/card-data.json" ]]
[[ ! -e "$tmpdir/filtered/card-data.provenance.json" ]]

# M: in stdout mode a filtered run skips the implicit data-root sidecar
# instead of certifying (and clobbering it with) partial bytes.
mkdir -p "$tmpdir/filtered-stdout/data/mtgjson"
cp "$FIXTURE" "$tmpdir/filtered-stdout/data/mtgjson/AtomicCards.json"
"$ORACLE_GEN_BIN" "$tmpdir/filtered-stdout/data" \
  --filter "lightning bolt" \
  >"$tmpdir/filtered-stdout/card-data.json" 2>"$tmpdir/filtered-stdout/stderr.log"
grep -Fq 'skipping card-data.provenance.json for filtered export' \
  "$tmpdir/filtered-stdout/stderr.log"
[[ ! -e "$tmpdir/filtered-stdout/data/card-data.provenance.json" ]]
[[ "$(jq 'length' "$tmpdir/filtered-stdout/card-data.json")" == 1 ]]

# N: the fixture checker's coverage-only mode refuses an export without a
# provenance sidecar, e.g. filtered output from the run above.
if python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
  --export-path "$tmpdir/filtered-stdout/card-data.json" \
  >"$tmpdir/filtered-stdout/checker.out" 2>"$tmpdir/filtered-stdout/checker.err"; then
  echo "expected coverage-only to reject an export without provenance" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISSING' "$tmpdir/filtered-stdout/checker.err"

# O: a sidecar for a different catalog is a mismatch, not an acceptance: the
# tiny-corpus export from H cannot green a check against the real corpus.
if [[ -f "$ROOT_DIR/data/mtgjson/AtomicCards.json" ]]; then
  if python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
    --export-path "$tmpdir/override/card-data.json" \
    >"$tmpdir/override/checker.out" 2>"$tmpdir/override/checker.err"; then
    echo "expected coverage-only to reject a foreign-catalog export" >&2
    exit 1
  fi
  grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/override/checker.err"
else
  echo "note: skipping block O (no data/mtgjson/AtomicCards.json to compare against)"
fi

# P: provenance that cannot identify an unfiltered export cannot certify
# completeness. Fresh oracle-gen output carries the attestation; a filtered
# export with its matching legacy sidecar (two hashes, no attestation —
# the pre-attestation producer wrote these for filtered runs) fails, as
# does a complete export whose sidecar lost the attestation. Both fail
# before the corpus comparison, so no real corpus is needed.
[[ "$(jq -r '.unfiltered' "$tmpdir/override/card-data.provenance.json")" == "true" ]]
[[ "$(jq -r '.unfiltered' "$tmpdir/default/output/card-data.provenance.json")" == "true" ]]
jq -n --arg source "$hash_a" \
  --arg data "$(sha256 "$tmpdir/filtered-stdout/card-data.json")" \
  '{source_corpus_sha256: $source, card_data_sha256: $data}' \
  >"$tmpdir/filtered-stdout/card-data.provenance.json"
if python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
  --export-path "$tmpdir/filtered-stdout/card-data.json" \
  >"$tmpdir/filtered-stdout/legacy.out" 2>"$tmpdir/filtered-stdout/legacy.err"; then
  echo "expected coverage-only to reject a legacy filtered pair" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/filtered-stdout/legacy.err"
grep -Fq 'attest an unfiltered export' "$tmpdir/filtered-stdout/legacy.err"
mkdir -p "$tmpdir/stripped"
cp "$tmpdir/default/output/card-data.json" "$tmpdir/stripped/card-data.json"
jq 'del(.unfiltered)' "$tmpdir/default/output/card-data.provenance.json" \
  >"$tmpdir/stripped/card-data.provenance.json"
if python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
  --export-path "$tmpdir/stripped/card-data.json" \
  >"$tmpdir/stripped/checker.out" 2>"$tmpdir/stripped/checker.err"; then
  echo "expected coverage-only to reject an unattested sidecar" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/stripped/checker.err"
grep -Fq 'attest an unfiltered export' "$tmpdir/stripped/checker.err"

# Q-S share one complete export generated from the local corpus, so the
# corpus is held constant while the CLI distinguishes green, a named
# missing row, and an export digest mismatch. The fixture must stay
# byte-identical throughout: coverage-only never writes.
if [[ -f "$ROOT_DIR/data/mtgjson/AtomicCards.json" ]]; then
  mkdir -p "$tmpdir/complete"
  "$ORACLE_GEN_BIN" "$ROOT_DIR/data" \
    --output "$tmpdir/complete/card-data.json" \
    --provenance-out "$tmpdir/complete/card-data.provenance.json" >/dev/null
  [[ "$(jq -r '.unfiltered' "$tmpdir/complete/card-data.provenance.json")" == "true" ]]
  fixture_snapshot() {
    (cd "$ROOT_DIR" && find crates/engine/tests/fixtures/integration_cards \
      -type f -exec shasum -a 256 {} + | sort) >"$1"
  }
  fixture_snapshot "$tmpdir/fixture.sha"
  fixture_unchanged() {
    fixture_snapshot "$tmpdir/fixture.now"
    cmp -s "$tmpdir/fixture.sha" "$tmpdir/fixture.now"
  }

  # Q: a matching complete export greens.
  python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
    --export-path "$tmpdir/complete/card-data.json" \
    >"$tmpdir/complete/checker.out" 2>"$tmpdir/complete/checker.err"
  grep -Fq 'covers all ' "$tmpdir/complete/checker.out"
  fixture_unchanged \
    || { echo "coverage-only green run modified the fixture" >&2; exit 1; }

  # R: removing one exported referenced row names it without writing shards.
  cp -r "$ROOT_DIR/crates/engine/tests/fixtures/integration_cards" \
    "$tmpdir/fixture-backup"
  grep -v -F '{"key":"proud wildbonder"' \
    "$ROOT_DIR/crates/engine/tests/fixtures/integration_cards/p.jsonl" \
    >"$tmpdir/p.jsonl"
  cat "$tmpdir/p.jsonl" \
    >"$ROOT_DIR/crates/engine/tests/fixtures/integration_cards/p.jsonl"
  set +e
  python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
    --export-path "$tmpdir/complete/card-data.json" \
    >"$tmpdir/complete/stale.out" 2>"$tmpdir/complete/stale.err"
  stale_code=$?
  set -e
  cp "$tmpdir/fixture-backup/p.jsonl" \
    "$ROOT_DIR/crates/engine/tests/fixtures/integration_cards/p.jsonl"
  fixture_unchanged \
    || { echo "coverage-only stale run modified the fixture" >&2; exit 1; }
  [[ "$stale_code" != 0 ]] \
    || { echo "expected coverage-only to name the removed row" >&2; exit 1; }
  grep -Fq 'proud wildbonder' "$tmpdir/complete/stale.err"

  # S: changed export bytes with the same sidecar are a digest mismatch,
  # not a silent acceptance. The digest is checked after the corpus, so
  # this outcome also proves the corpus matched.
  mkdir -p "$tmpdir/flipped"
  cp "$tmpdir/complete/card-data.json" "$tmpdir/flipped/card-data.json"
  cp "$tmpdir/complete/card-data.provenance.json" \
    "$tmpdir/flipped/card-data.provenance.json"
  python3 - "$tmpdir/flipped/card-data.json" <<'EOF'
import json
import sys
path = sys.argv[1]
with open(path, encoding="utf-8") as handle:
    export = json.load(handle)
key = next(iter(export))
export[key]["mana_cost"] = "flipped"
with open(path, "w", encoding="utf-8") as handle:
    json.dump(export, handle)
EOF
  if python3 "$ROOT_DIR/scripts/gen-test-fixture.py" --coverage-only \
    --export-path "$tmpdir/flipped/card-data.json" \
    >"$tmpdir/flipped/checker.out" 2>"$tmpdir/flipped/checker.err"; then
    echo "expected coverage-only to reject flipped export bytes" >&2
    exit 1
  fi
  grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/flipped/checker.err"
  grep -Fq 'exact card-data.json bytes' "$tmpdir/flipped/checker.err"
  fixture_unchanged \
    || { echo "coverage-only mismatch run modified the fixture" >&2; exit 1; }
else
  echo "note: skipping blocks Q-S (no data/mtgjson/AtomicCards.json to generate from)"
fi

echo "card-data provenance H-S matrix: ok"
