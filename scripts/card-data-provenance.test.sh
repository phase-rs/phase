#!/usr/bin/env bash
set -euo pipefail

# The matrix imports checkout Python modules and must leave no trace there:
# CPython would otherwise write __pycache__ bytecode beside them (invisible
# to git status via .gitignore) that the exit trap cannot remove. Scoped to
# this script's children only.
export PYTHONDONTWRITEBYTECODE=1

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ORACLE_GEN_BIN="${ORACLE_GEN_BIN:-$ROOT_DIR/target/tool/oracle-gen}"
COVERAGE_REPORT_BIN="${COVERAGE_REPORT_BIN:-$ROOT_DIR/target/tool/coverage-report}"
FIXTURE="$ROOT_DIR/data/mtgjson/test_fixture.json"
# shellcheck source=scripts/lib/sha256.sh
source "$ROOT_DIR/scripts/lib/sha256.sh"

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
  "${SHA256_CMD[@]}" "$1" | awk '{print $1}'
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

# Q-S share one miniature repository layout staged from the checked-in
# MTGJSON test corpus, so they run with no downloaded data: the corpus is
# held constant while the real CLI distinguishes green, a named missing
# row, and an export digest mismatch. The CLI and its shared module are
# staged into the miniature repo (mirroring fixture_shards_tests.py) and
# the staged copy is invoked, so the checker's script-relative root
# resolves inside the miniature layout with no test-only redirect in the
# script itself. Q-S stage checked-in inputs (the CLI and its shared module)
# from the checkout and keep every fixture write inside the temporary layout,
# so interrupting the test cannot touch the checkout.
mkdir -p "$tmpdir/mini/data/mtgjson" "$tmpdir/mini/out"
mkdir -p "$tmpdir/mini/crates/engine/tests" "$tmpdir/mini/crates/engine/src"
mkdir -p "$tmpdir/mini/crates/phase-parser/src" "$tmpdir/mini/crates/phase-ai/src"
mkdir -p "$tmpdir/mini/crates/engine/tests/fixtures/integration_cards"
mkdir -p "$tmpdir/mini/scripts/lib"
cp "$FIXTURE" "$tmpdir/mini/data/mtgjson/AtomicCards.json"
cp "$ROOT_DIR/scripts/gen-test-fixture.py" "$tmpdir/mini/scripts/"
cp "$ROOT_DIR/scripts/lib/fixture_shards.py" "$tmpdir/mini/scripts/lib/"
MINI_CHECKER="$tmpdir/mini/scripts/gen-test-fixture.py"
"$ORACLE_GEN_BIN" "$tmpdir/mini/data" \
  --output "$tmpdir/mini/out/card-data.json" \
  --provenance-out "$tmpdir/mini/out/card-data.provenance.json" >/dev/null
[[ "$(jq -r '.unfiltered' "$tmpdir/mini/out/card-data.provenance.json")" == "true" ]]
[[ "$(jq -r '.source_corpus_sha256' "$tmpdir/mini/out/card-data.provenance.json")" \
  == "$(sha256 "$tmpdir/mini/data/mtgjson/AtomicCards.json")" ]]
cat >"$tmpdir/mini/crates/engine/tests/tiny_scan.rs" <<'EOF'
fn tiny_scan() {
    let _bolt = "Lightning Bolt";
    let _shock = "Shock";
    let _decoy = "not a real card name";
}
EOF
touch "$tmpdir/mini/crates/phase-ai/src/search.rs"
python3 - "$tmpdir/mini" "$ROOT_DIR" <<'EOF'
import json
import sys
from pathlib import Path

mini, repo = Path(sys.argv[1]), Path(sys.argv[2])
sys.path.insert(0, str(repo / "scripts" / "lib"))
import fixture_shards

export = json.loads((mini / "out" / "card-data.json").read_text(encoding="utf-8"))
for key in ("lightning bolt", "shock"):
    assert key in export, f"tiny export lacks {key}"
# Mirror the checker's PARSER_BACKED_FIXTURE_CARDS: those rows must stay
# out of the staged fixture (the checker errors if they leak in).
fixture = {k: v for k, v in export.items()
           if k not in ("witherbloom apprentice", "sakashima of a thousand faces")}
fixture_shards.write_shards(
    mini / "crates" / "engine" / "tests" / "fixtures" / "integration_cards",
    fixture_shards.render_shards(fixture),
)
print(f"staged {len(fixture)} fixture rows", file=sys.stderr)
EOF
fixture_snapshot() {
  (cd "$tmpdir/mini" && find crates/engine/tests/fixtures/integration_cards \
    -type f -exec "${SHA256_CMD[@]}" {} + | sort) >"$1"
}
fixture_snapshot "$tmpdir/mini-fixture.sha"
fixture_unchanged() {
  fixture_snapshot "$tmpdir/mini-fixture.now"
  cmp -s "$tmpdir/mini-fixture.sha" "$tmpdir/mini-fixture.now"
}

# Q: a matching complete export greens, writing nothing.
python3 "$MINI_CHECKER" \
  --coverage-only --export-path "$tmpdir/mini/out/card-data.json" \
  >"$tmpdir/mini/checker.out" 2>"$tmpdir/mini/checker.err"
grep -Fq 'covers all ' "$tmpdir/mini/checker.out"
fixture_unchanged \
  || { echo "coverage-only green run modified the fixture" >&2; exit 1; }

# R: removing one selected row names it, and the checker leaves the
# deliberately stale tree byte-identical (compared before and after the
# invocation, with no restore in between).
cp -r "$tmpdir/mini/crates/engine/tests/fixtures/integration_cards" \
  "$tmpdir/mini-fixture-backup"
grep -v -F '{"key":"shock"' \
  "$tmpdir/mini/crates/engine/tests/fixtures/integration_cards/s.jsonl" \
  >"$tmpdir/mini-s.jsonl"
cat "$tmpdir/mini-s.jsonl" \
  >"$tmpdir/mini/crates/engine/tests/fixtures/integration_cards/s.jsonl"
fixture_snapshot "$tmpdir/mini-fixture-stale.sha"
set +e
python3 "$MINI_CHECKER" \
  --coverage-only --export-path "$tmpdir/mini/out/card-data.json" \
  >"$tmpdir/mini/stale.out" 2>"$tmpdir/mini/stale.err"
stale_code=$?
set -e
fixture_snapshot "$tmpdir/mini-fixture.now"
cmp -s "$tmpdir/mini-fixture-stale.sha" "$tmpdir/mini-fixture.now" \
  || { echo "coverage-only stale run modified the fixture" >&2; exit 1; }
[[ "$stale_code" != 0 ]] \
  || { echo "expected coverage-only to name the removed row" >&2; exit 1; }
grep -Fq 'shock' "$tmpdir/mini/stale.err"
cp "$tmpdir/mini-fixture-backup/s.jsonl" \
  "$tmpdir/mini/crates/engine/tests/fixtures/integration_cards/s.jsonl"

# S: changed export bytes with the same sidecar are a digest mismatch,
# not a silent acceptance. The digest is checked after the corpus, so
# this outcome also proves the corpus matched.
mkdir -p "$tmpdir/mini-flipped"
cp "$tmpdir/mini/out/card-data.json" "$tmpdir/mini-flipped/card-data.json"
cp "$tmpdir/mini/out/card-data.provenance.json" \
  "$tmpdir/mini-flipped/card-data.provenance.json"
python3 - "$tmpdir/mini-flipped/card-data.json" <<'EOF'
import json
import sys
path = sys.argv[1]
with open(path, encoding="utf-8") as handle:
    export = json.load(handle)
export["lightning bolt"]["mana_cost"] = "flipped"
with open(path, "w", encoding="utf-8") as handle:
    json.dump(export, handle)
EOF
if python3 "$MINI_CHECKER" \
  --coverage-only --export-path "$tmpdir/mini-flipped/card-data.json" \
  >"$tmpdir/mini-flipped/checker.out" 2>"$tmpdir/mini-flipped/checker.err"; then
  echo "expected coverage-only to reject flipped export bytes" >&2
  exit 1
fi
grep -Fq 'CARD_DATA_PROVENANCE_MISMATCH' "$tmpdir/mini-flipped/checker.err"
grep -Fq 'exact card-data.json bytes' "$tmpdir/mini-flipped/checker.err"
fixture_unchanged \
  || { echo "coverage-only mismatch run modified the fixture" >&2; exit 1; }

echo "card-data provenance H-S matrix: ok"
