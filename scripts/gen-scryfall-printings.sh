#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/scryfall-fetch.sh"

DATA_DIR="data/scryfall"
CARDS_FILE="${SCRYFALL_DEFAULT_CARDS_FILE:-$DATA_DIR/default-cards.json}"
OUTPUT="${SCRYFALL_PRINTINGS_OUTPUT:-client/public/scryfall-printings.json}"

SINGLETONS="${OUTPUT%.json}-singletons.json"

CATALOG="$SCRIPT_DIR/../crates/engine/data/basic-land-art-v1.json"
VALIDATOR="$SCRIPT_DIR/validate-basic-land-art.sh"

echo "=== Scryfall Printings Generation ==="

# The renderer validator checks the multiple index's base schema and land tuples.
FINISH_METADATA_JQ='
  def string_array: type == "array" and all(.[]; type == "string");
  def finish_metadata:
    has("frame") and (.frame | type == "string" or type == "null")
    and (.games | string_array) and (.finishes | string_array) and (.promo_types | string_array);
'

current_printings() {
  jq -e "$FINISH_METADATA_JQ"'all(.[][]; finish_metadata)' "$1" >/dev/null
}

valid_singletons() {
  # Match the browser's singleton row schema and require current finish metadata.
  jq -es --argjson min_rows "$2" "$FINISH_METADATA_JQ"'
    def face:
      type == "object"
      and all(.small, .normal, .art_crop; type == "null" or type == "string")
      and ((has("orientation") | not) or .orientation == "portrait" or .orientation == "landscape");
    def singleton_row:
      type == "object"
      and all(.id, .set, .set_name, .collector_number, .released_at, .border_color; type == "string")
      and (.frame_effects | string_array) and (.full_art | type == "boolean")
      and (.faces | type == "array" and length > 0 and all(.[]; face))
      and finish_metadata;
    length == 1 and (.[0] | type == "object" and length >= $min_rows and all(.[]; singleton_row))
  ' "$1" >/dev/null
}

refresh_printings=1
if [ -f "$OUTPUT" ]; then
  "$VALIDATOR" renderer "$CATALOG" "$OUTPUT"
  if current_printings "$OUTPUT"; then
    refresh_printings=0
  else
    echo "Refreshing $OUTPUT to include finish metadata..."
  fi
fi

refresh_singletons=1
# An empty installed catalog is stale, but a fresh projection can have no singleton rows.
if [ -f "$SINGLETONS" ] && valid_singletons "$SINGLETONS" 1; then
  refresh_singletons=0
fi
if [ "$refresh_printings" = 0 ] && [ "$refresh_singletons" = 0 ]; then
  echo "Skipping generation — $OUTPUT and $SINGLETONS already exist (delete to regenerate)."
  exit 0
fi

if [ ! -f "$CARDS_FILE" ]; then
  echo "Downloading Scryfall default-cards bulk data..."
  mkdir -p "$DATA_DIR"
  scryfall_fetch_bulk default_cards "$CARDS_FILE"
  echo "Downloaded $CARDS_FILE."
fi

mkdir -p "$(dirname "$OUTPUT")"
candidate=$(mktemp "${OUTPUT}.XXXXXX")
singleton_candidate=$(mktemp "${SINGLETONS}.XXXXXX")
trap 'rm -f -- "$candidate" "$singleton_candidate"' EXIT

# Build a printings index keyed by oracle_id.
#
# Only cards with multiple printing rows are included. Each oracle_id maps
# to an array of PrintingEntry objects
# sorted by released_at descending (newest first).
#
# Face images: a face's own image_uris wins (DFCs), otherwise the card's
# top-level image_uris (split, adventure, flip and other one-image layouts,
# whose card_faces carry no image_uris), as in gen-scryfall-images.sh.
#
# Reversible cards omit root-level `oracle_id`; group by
# `card_faces[0].oracle_id` instead (issue #2031).
#
# Non-playable layouts (token, emblem, art_series, etc.) are excluded.
# `scheme` is deliberately NOT excluded: schemes reprinted across ARCH, OARC
# (API code oe01), and the DSC commander decks (collector numbers 328-367)
# get the same multi-printing art choice as any other card.
# `planar` is deliberately NOT excluded either: planes and phenomena (both
# share Scryfall's `planar` layout) reprinted across HOP (API code ohop),
# PC2 (opc2), the Planechase Anthology (opca), and commander decks such as
# MOC get the same treatment for the Planechase panel's art choice.
NON_PLAYABLE='["token","double_faced_token","emblem","art_series","vanguard","augment","host"]'

PRINTING_ENTRY_JQ='def printing_entry:
  . as $card |
  {
    id: .id,
    set: .set,
    set_name: .set_name,
    collector_number: .collector_number,
    finishes: (.finishes // []),
    promo_types: (.promo_types // []),
    games: (.games // []),
    frame: .frame,
    released_at: .released_at,
    border_color: .border_color,
    frame_effects: (.frame_effects // []),
    full_art: (.full_art // false),
    faces: (if .card_faces then
      [.card_faces[] | {
        normal: (.image_uris.normal // $card.image_uris.normal),
        art_crop: (.image_uris.art_crop // $card.image_uris.art_crop)
      }]
    else
      [{normal: .image_uris.normal, art_crop: .image_uris.art_crop}]
    end)
  };'

if [ "$refresh_printings" = 1 ]; then
  echo "Generating $OUTPUT..."
  jq -c --argjson exclude "$NON_PLAYABLE" "$PRINTING_ENTRY_JQ"'
  [.[] | . as $card |
    (.oracle_id // .card_faces[0].oracle_id) as $oracle_id |
    select($oracle_id != null) |
    select(.layout as $l | $exclude | index($l) | not) |
    select(.set != "plst") |
    {
      oracle_id: $oracle_id,
      entry: ($card | printing_entry)
    }
  ] |
  group_by(.oracle_id) |
  [.[] | select(length > 1)] |
  map({
    key: .[0].oracle_id,
    value: ([.[].entry] | sort_by(.released_at) | reverse)
  }) |
  from_entries
' "$CARDS_FILE" > "$candidate"

  "$VALIDATOR" renderer "$CATALOG" "$candidate"
  current_printings "$candidate" || { echo "Invalid finish metadata in $OUTPUT candidate" >&2; exit 1; }
fi

if [ "$refresh_singletons" = 1 ]; then
  # Count distinct paper printings independently of the multiple-art catalog.
  # Keep exact faces in this sidecar for owner-art admission.
  jq -c --argjson exclude "$NON_PLAYABLE" "$PRINTING_ENTRY_JQ"'
  [.[] |
    (.oracle_id // .card_faces[0].oracle_id) as $oracle_id |
    select($oracle_id != null and (.games | index("paper"))) |
    select(.layout as $l | $exclude | index($l) | not) |
    printing_entry + {oracle_id: $oracle_id}
  ] |
  group_by(.oracle_id) |
  map(unique_by([.set, .collector_number]) |
    select(length == 1 and .[0].set != "plst") |
    {key: .[0].oracle_id, value: (.[0] | del(.oracle_id) | with_entries(select(.value != null or .key == "frame")))}
  ) |
  from_entries
' "$CARDS_FILE" > "$singleton_candidate"

  valid_singletons "$singleton_candidate" 0 || { echo "Invalid $SINGLETONS candidate" >&2; exit 1; }
fi

if [ "$refresh_singletons" = 1 ]; then
  chmod a+r "$singleton_candidate"
  mv -f -- "$singleton_candidate" "$SINGLETONS"
  echo "Generated $SINGLETONS"
fi

if [ "$refresh_printings" = 1 ]; then
  chmod a+r "$candidate"
  mv -f -- "$candidate" "$OUTPUT"
  ENTRY_COUNT=$(jq 'length' "$OUTPUT")
  FILE_SIZE=$(du -h "$OUTPUT" | cut -f1)
  echo "Generated $OUTPUT ($FILE_SIZE, $ENTRY_COUNT oracle_ids with multiple artworks)"
fi
