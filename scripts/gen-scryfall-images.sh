#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "$SCRIPT_DIR/lib/scryfall-fetch.sh"

DATA_DIR="data/scryfall"
ORACLE_FILE="${SCRYFALL_ORACLE_FILE:-$DATA_DIR/oracle-cards.json}"
OUTPUT="${SCRYFALL_IMAGES_OUTPUT:-client/public/scryfall-data.json}"

echo "=== Scryfall Data Generation ==="

# Download oracle-cards bulk data if not present
if [ ! -f "$ORACLE_FILE" ]; then
  echo "Downloading Scryfall oracle-cards bulk data..."
  mkdir -p "$DATA_DIR"
  scryfall_fetch_bulk oracle_cards "$ORACLE_FILE"
  echo "Downloaded $ORACLE_FILE."
fi

if [ -f "$OUTPUT" ]; then
  echo "Skipping generation — $OUTPUT already exists (delete to regenerate)."
  exit 0
fi

echo "Generating $OUTPUT..."
mkdir -p "$(dirname "$OUTPUT")"

# Build a combined image + card metadata map from oracle-cards bulk data.
#
# Keys (all lowercased):
#   1. The card's `oracle_id` (Scryfall's stable per-card identifier). This is
#      the *canonical* lookup path — the engine carries `printed_ref.oracle_id`
#      on every battlefield object and the frontend resolves images by it.
#      Reversible cards (`layout: "reversible_card"`) omit root-level
#      `oracle_id`; the jq transform falls back to `card_faces[0].oracle_id`
#      (both faces share the same id — see issue #2031).
#      Keying by oracle_id sidesteps the name-asymmetry trap that breaks
#      MDFCs played as their Scryfall-back face (e.g. Mystic Peak, the back
#      face of "Pinnacle Monk // Mystic Peak", was unreachable when keyed by
#      `card_faces[0].name` alone).
#   2. The card's display name (`$card.name`). Retained for legacy callers
#      that only have a card name in scope (lobby, deck builder, hand UI for
#      face-down cards) and for cards loaded into the engine without a
#      printed_ref (synthesized objects, future paths).
#   3. The front-face name (`$card.card_faces[0].name`) when it differs from
#      `$card.name`. Same legacy rationale.
#
# Back-face names are NOT keys — they would collide across cards (e.g. an
# art_series "Forest // Forest" overwriting basic Forest). The oracle_id
# path supersedes the back-face-name use case anyway.
#
# Non-playable layouts (token, emblem, art_series, etc.) are excluded from the
# main card entries to prevent name collisions with real cards.
#
# `scheme` is deliberately NOT excluded: the engine supports the Archenemy
# format, and scheme game objects resolve their art through this map by
# oracle_id (ArchenemyPanel + hover preview). Scheme printings live in ARCH,
# OARC (API code oe01, "Archenemy: Nicol Bolas Schemes"), and the DSC
# commander decks (collector numbers 328-367); oracle-cards carries one
# representative printing per scheme oracle, which is the image this map
# serves. Name keys are collision-safe: the 102 scheme names share no
# lowercase name with any of the other ~35k MTGJSON card names (measured
# against AtomicCards.json; re-measure if a future set reuses a scheme name
# for a playable card, since from_entries resolves duplicates last-wins).
#
# `planar` is deliberately NOT excluded either, for the same reason: the
# engine supports the Planechase format, and plane/phenomenon game objects
# (both share Scryfall's `planar` layout) resolve their art through this map
# by oracle_id (PlanechasePanel + hover preview). Planar printings live in
# HOP (API code ohop, "Planechase Planes"), PC2 (opc2), the Planechase
# Anthology (opca), and commander decks such as MOC; oracle-cards carries one
# representative printing per planar oracle. Name keys are collision-safe:
# the 205 planar-layout names share no lowercase name with any of the other
# ~35k MTGJSON card names (measured against AtomicCards.json; same
# re-measure caveat as schemes above).
#
# Each entry value contains:
#   - oracle_id        — Scryfall's stable per-card id (mirrors the key path)
#   - face_names       — lowercased face names in Scryfall's card_faces order;
#                        single-element when the card has no `card_faces`.
#                        Used by the frontend to resolve `faceIndex` from the
#                        engine-reported `printed_ref.face_name`.
#   - faces            — array of {normal, art_crop, orientation} per face.
#                        `normal`/`art_crop` are image URLs; `orientation` is
#                        "landscape" when that face is printed sideways and
#                        the frontend must turn the image to read it, else
#                        "portrait". Scryfall `split` layouts (split cards,
#                        Rooms) are rotated as a whole image, except Aftermath
#                        cards (card `keywords` include "Aftermath"): Scryfall
#                        lays them out as `split` too, but they are printed
#                        portrait with only the Aftermath half sideways, so
#                        both faces stay upright. A battle face (type line
#                        includes Battle) is printed landscape while its back
#                        face (e.g. Awaken the Maelstrom on Invasion of Alara,
#                        a `transform` card) is portrait.
#   - layout           — Scryfall layout string (e.g. "flip", which the
#                        frontend uses for the 180-degree preview spin).
#                        Older faces without orientation fall back to a split
#                        layout whose keywords lack Aftermath.
#   - name, mana_cost, cmc, type_line, colors, color_identity, keywords
#
# Token entries are included separately with a "token:" prefix key to avoid
# name collisions (e.g., a card named "Saproling" vs a Saproling token).
# The frontend resolves token images via this prefix key, avoiding live
# Scryfall API calls at runtime.
NON_PLAYABLE='["token","double_faced_token","emblem","art_series","vanguard","augment","host"]'

jq -c --argjson exclude "$NON_PLAYABLE" "$SCRYFALL_JQ_PRELUDE"'
  # Printed orientation of one face (a card_faces element, or the card itself
  # when it has none); see the `faces` entry above. `$keywords` is the card-level
  # list emitted as the entry `keywords` field, so every face of an Aftermath
  # card is judged by the whole card.
  def face_orientation($layout; $keywords; $type_line):
    if ($layout == "split" and ((($keywords // []) | index("Aftermath")) == null))
      or (((($type_line // "") | split(" — ") | .[0] // "") | split(" ") | index("Battle")) != null)
    then "landscape"
    else "portrait"
    end;

  # Playable cards
  ([.[] |
    select(.layout as $l | $exclude | index($l) | not) |
    . as $card |
    ($card.oracle_id // $card.card_faces[0].oracle_id) as $oracle_id |
    select($oracle_id != null) |
    ($card.keywords // $card.card_faces[0].keywords // []) as $keywords |
    {
      oracle_id: $oracle_id,
      face_names: (if $card.card_faces then
        [$card.card_faces[] | .name | js_downcase]
      else
        [$card.name | js_downcase]
      end),
      faces: (if $card.card_faces then
        [$card.card_faces[] | {
          normal: (.image_uris.normal // $card.image_uris.normal),
          art_crop: (.image_uris.art_crop // $card.image_uris.art_crop),
          orientation: face_orientation($card.layout; $keywords; .type_line)
        }]
      else
        [{
          normal: $card.image_uris.normal,
          art_crop: $card.image_uris.art_crop,
          orientation: face_orientation($card.layout; $keywords; $card.type_line)
        }]
      end),
      layout: $card.layout,
      name: $card.name,
      mana_cost: ($card.mana_cost // $card.card_faces[0].mana_cost // ""),
      cmc: ($card.cmc // $card.card_faces[0].cmc // 0),
      type_line: ($card.type_line // $card.card_faces[0].type_line // ""),
      colors: ($card.colors // $card.card_faces[0].colors // []),
      color_identity: ($card.color_identity // $card.card_faces[0].color_identity // []),
      keywords: $keywords
    } as $entry |
    (
      ([$oracle_id | ascii_downcase]) +
      [$card.name | js_downcase] +
      if $card.card_faces and ($card.card_faces[0].name != $card.name)
      then [$card.card_faces[0].name | js_downcase]
      else [] end
    ) | unique[] |
    select(. != null) |
    {key: ., value: $entry}
  ]) +
  # Token entries (keyed with "token:" prefix).
  # Only single-face layout == "token" tokens are included; double_faced_token is
  # in $exclude above and has no top-level oracle_text, so DFC tokens are not
  # supported here. oracle_text carries the token rules text (e.g. the Pilot
  # token crew ability) so the /card bot can show it. It is a VALUE, not a lookup
  # key, so the js_downcase/ascii_downcase distinction does not apply.
  ([.[] |
    select(.layout == "token") |
    select(.image_uris.normal != null) |
    . as $tok |
    {
      oracle_id: $tok.oracle_id,
      face_names: [$tok.name | js_downcase],
      faces: [{
        normal: $tok.image_uris.normal,
        art_crop: $tok.image_uris.art_crop,
        orientation: face_orientation($tok.layout; $tok.keywords; $tok.type_line)
      }],
      layout: $tok.layout,
      name: $tok.name,
      mana_cost: "",
      cmc: 0,
      type_line: $tok.type_line,
      oracle_text: ($tok.oracle_text // null),
      colors: ($tok.colors // []),
      color_identity: ($tok.color_identity // []),
      keywords: ($tok.keywords // []),
      power: ($tok.power // null),
      toughness: ($tok.toughness // null)
    } as $entry |
    {key: ("token:" + ($tok.name | js_downcase)), value: $entry}
  ]) | from_entries
' "$ORACLE_FILE" > "$OUTPUT"

ENTRY_COUNT=$(jq 'length' "$OUTPUT")
FILE_SIZE=$(du -h "$OUTPUT" | cut -f1)
echo "Generated $OUTPUT ($FILE_SIZE, $ENTRY_COUNT entries)"
