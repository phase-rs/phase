#!/usr/bin/env bash
# Regenerates data/combo-seeds.json: the combo seed cards with their roles, and every Commander
# Spellbook variant whose listed cards are all seed cards (template requirements unchecked), with
# the resource families it produces. Prints the census (clean / unclean per seed) from
# data/coverage-data.json.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
source scripts/lib/scryfall-fetch.sh

SEEDS="data/combo-seeds.json"
ATOMIC="data/mtgjson/AtomicCards.json"
COVERAGE="data/coverage-data.json"
VARIANTS="data/csb-variants.json.gz"
VARIANTS_URL="https://json.commanderspellbook.com/variants.json.gz"

for file in "$SEEDS" "$ATOMIC"; do
  [ -f "$file" ] || { echo "missing $file" >&2; exit 1; }
done
if [ ! -f "$COVERAGE" ]; then
  echo "missing $COVERAGE; run ./scripts/gen-card-data.sh first" >&2
  exit 1
fi

csb_validate() {
  gzip -t "$1" && zcat "$1" | jq -e '.variants | type == "array"' >/dev/null
}

# A single unparameterized GET of CSB's bulk export, so no card name leaves the machine.
tmp=$(mktemp "${VARIANTS}.XXXXXX")
if ! "${SCRYFALL_CURL[@]}" -o "$tmp" "$VARIANTS_URL" || ! csb_validate "$tmp"; then
  echo "download of $VARIANTS_URL failed or is not CSB's variants export" >&2
  rm -f "$tmp"
  exit 1
fi
scryfall_finalize_download "$tmp" "$VARIANTS" csb_validate

names=$(mktemp)
seeds=$(mktemp)
out=$(mktemp "${SEEDS}.XXXXXX")
trap 'rm -f "$names" "$seeds" "$out"' EXIT

jq -c '.data | keys | map({key: ., value: true}) | from_entries' "$ATOMIC" > "$names"
jq -c --slurpfile names "$names" '
  .seeds | map(select($names[0][.name] // false))
' "$SEEDS" > "$seeds"
jq -r --slurpfile kept "$seeds" '
  .seeds[].name | select(. as $n | $kept[0] | map(.name) | index($n) | not)
  | "unresolved seed dropped: \(.)"
' "$SEEDS" >&2

# Feature -> ResourceFamily, first match wins; an unmatched feature names no family.
zcat "$VARIANTS" | jq --slurpfile seeds "$seeds" \
  --arg mtgjson "$(jq -r .meta.version "$ATOMIC")" \
  --arg source "$VARIANTS_URL" \
  --arg terms "https://commanderspellbook.com/terms/" '
  def family:
    ascii_downcase as $f
    | if   ($f | contains("mana")) then "Mana"
      elif ($f | contains("tokens")) then "Tokens"
      elif ($f | contains("damage")) then "Damage"
      elif ($f | contains("lifeloss"))
        or (($f | contains("lifegain")) and ($f | contains("triggers") | not)) then "Drain"
      elif ($f | contains("mill")) then "Mill"
      elif ($f | contains("death triggers")) or ($f | contains("sacrifice triggers"))
        or ($f | contains("ltb")) then "Death"
      elif ($f | contains("landfall")) then "Landfall"
      elif ($f | contains("card draw")) or ($f | contains("draw triggers")) then "Draw"
      elif ($f | contains("combat phases")) then "Combat"
      elif ($f | contains("counters on")) then "Counters"
      else empty end;
  ($seeds[0] | map({key: .name, value: true}) | from_entries) as $is_seed
  | {
      provenance: {
        source: $source,
        export_timestamp: .timestamp,
        export_version: .version,
        mtgjson_version: $mtgjson,
        terms: $terms
      },
      seeds: $seeds[0],
      combos: [
        .variants[]
        | select(.status == "OK")
        | select(all(.uses[]; $is_seed[.card.name] // false))
        | {cards: ([.uses[].card.name] | sort), families: [.produces[].feature.name | family]}
        | select(.families | length > 0)
      ]
      | group_by(.cards)
      | map({cards: .[0].cards, families: (map(.families[]) | unique)})
    }
' > "$out"

# The seed-class corpus test reads the tracked file, so a refresh may not shrink what it requires:
# no seed name, and no class (a non-commander seed's role with a family of a combo it is in, by
# front face).
dropped=$(jq -r --slurpfile new "$out" '
  def front: split(" // ")[0];
  def classes:
    (.seeds | map({key: (.name | front), value: .role}) | from_entries) as $role
    | [.combos[] | .families as $families
        | [.cards[] | front | $role[.] // empty | select(. != "commander")] | unique[]
        | . as $r | $families[] | "\($r)/\(.)"]
    | unique;
  ((.seeds | map(.name)) - ($new[0].seeds | map(.name)) | map("seed: \(.)")[]),
  ((classes - ($new[0] | classes)) | map("class: \(.)")[])
' "$SEEDS")
if [ -n "$dropped" ]; then
  printf '%s\n' "$dropped" >&2
  echo "refusing to overwrite $SEEDS: the refresh drops the members above" >&2
  exit 1
fi
mv -f "$out" "$SEEDS"

# Census: a DFC seed is looked up by its front face.
jq -r --slurpfile coverage "$COVERAGE" '
  ($coverage[0].cards | map({key: .card_name, value: .supported}) | from_entries) as $supported
  | .seeds[].name
  | (split(" // ")[0]) as $front
  | "\(if $supported[$front] then "clean" else "unclean" end)\t\(.)"
' "$SEEDS"
