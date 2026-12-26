#!/usr/bin/env bash
# gen-combo-seeds.sh refuses a refresh that drops a seed class or a seed name and leaves the
# tracked file untouched; a refresh that drops nothing rewrites it. The download is stubbed with a fixture
# Commander Spellbook export.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
root=$(mktemp -d)
trap 'rm -rf -- "$root"' EXIT
mkdir -p "$root/scripts/lib" "$root/data/mtgjson"
cp "$SCRIPT_DIR/gen-combo-seeds.sh" "$root/scripts/"
cat > "$root/scripts/lib/scryfall-fetch.sh" <<'EOF'
stub_curl() { cp "$STUB_EXPORT" "$2"; }
SCRYFALL_CURL=(stub_curl)
scryfall_finalize_download() { mv -f "$1" "$2"; }
EOF

jq -n '{meta: {version: "fixture"}, data: {Alpha: [{}], Beta: [{}], Gamma: [{}]}}' \
  > "$root/data/mtgjson/AtomicCards.json"
jq -n '{cards: [{card_name: "Alpha", supported: true}]}' > "$root/data/coverage-data.json"
jq -n '{
  seeds: [{name: "Alpha", role: "mana"}, {name: "Beta", role: "untap"}, {name: "Gamma", role: "copy"}],
  combos: [
    {cards: ["Alpha", "Beta"], families: ["Mana"]},
    {cards: ["Alpha", "Gamma"], families: ["Mana", "Tokens"]}
  ]
}' > "$root/data/combo-seeds.json"
cp "$root/data/combo-seeds.json" "$root/tracked.json"

# A CSB export holding `$keep` of the fixture's two variants.
export_of() {
  jq -n --argjson keep "$1" '{timestamp: "fixture-export", version: 1, variants: [
    {status: "OK", uses: [{card: {name: "Alpha"}}, {card: {name: "Beta"}}],
      produces: [{feature: {name: "Infinite colorless mana"}}]},
    {status: "OK", uses: [{card: {name: "Alpha"}}, {card: {name: "Gamma"}}],
      produces: [{feature: {name: "Infinite colorless mana"}}, {feature: {name: "Infinite creature tokens"}}]}
  ][:$keep]}' | gzip -n > "$root/export-$1.json.gz"
  echo "$root/export-$1.json.gz"
}

if STUB_EXPORT=$(export_of 1) bash "$root/scripts/gen-combo-seeds.sh" > "$root/log" 2>&1; then
  cat "$root/log" >&2
  echo "FAIL: a refresh dropping a class succeeded" >&2
  exit 1
fi
for class in "class: copy/Mana" "class: copy/Tokens" "class: mana/Tokens"; do
  grep -Fqx -- "$class" "$root/log" || { cat "$root/log" >&2; echo "FAIL: $class not printed" >&2; exit 1; }
done
cmp "$root/tracked.json" "$root/data/combo-seeds.json"

# Delta is in no combo, so every class survives and only its name is dropped.
jq '.seeds += [{name: "Delta", role: "untap"}]' "$root/tracked.json" > "$root/data/combo-seeds.json"
cp "$root/data/combo-seeds.json" "$root/tracked-delta.json"
if STUB_EXPORT=$(export_of 2) bash "$root/scripts/gen-combo-seeds.sh" > "$root/log" 2>&1; then
  cat "$root/log" >&2
  echo "FAIL: a refresh dropping a seed name succeeded" >&2
  exit 1
fi
grep -Fqx -- "seed: Delta" "$root/log" || { cat "$root/log" >&2; echo "FAIL: seed: Delta not printed" >&2; exit 1; }
cmp "$root/tracked-delta.json" "$root/data/combo-seeds.json"
cp "$root/tracked.json" "$root/data/combo-seeds.json"

STUB_EXPORT=$(export_of 2) bash "$root/scripts/gen-combo-seeds.sh" > "$root/log" 2>&1 \
  || { cat "$root/log" >&2; echo "FAIL: a full refresh was refused" >&2; exit 1; }
jq -e '.provenance.export_timestamp == "fixture-export" and (.combos | length) == 2' \
  "$root/data/combo-seeds.json" > /dev/null \
  || { echo "FAIL: the full refresh did not rewrite the file" >&2; exit 1; }
echo "gen-combo-seeds.test.sh: ok"
