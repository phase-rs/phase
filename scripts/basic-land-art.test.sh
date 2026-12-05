#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
catalog="$SCRIPT_DIR/../crates/engine/data/basic-land-art-v1.json"
validator="$SCRIPT_DIR/validate-basic-land-art.sh"
generator="$SCRIPT_DIR/gen-scryfall-printings.sh"

dir=$(mktemp -d)
trap 'rm -rf -- "$dir"' EXIT
cp "$catalog" "$dir/original-catalog.json"

oracle=46a07b53-ff58-4bd6-80dd-ded2eb0e29a3
barry=00000000-0000-0000-0000-000000000001
alias_id=d8c0de06-7782-4d2b-93ba-ef42cd5f79b4
alias_art=134a9ef4-e082-4518-8903-b2aaf47748f1
singleton=003d9c17-5d5c-469f-ad87-d78faf55e025 # Seedship Agrarian, EOE 204
singleton_id=2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2
singleton_image="https://cards.scryfall.io/normal/front/2/f/$singleton_id.jpg"

# Oracle IDs from MTGJSON AtomicCards, fixed independently of the catalog under test.
jq -n --arg barry "$barry" '
  {
    "Plains": "bc71ebf6-2056-41f7-be35-b2e5c34afa99",
    "Island": "b2c6aa39-2d2a-459c-a555-fb48ba993373",
    "Swamp": "56719f6a-1a6c-4c0a-8d21-18f7d7350b68",
    "Mountain": "a3fb7228-e76b-4e96-a40e-20b5fed75685",
    "Forest": "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6",
    "Snow-Covered Plains": "ac8cc74d-e43b-4118-bba0-dfa8b9c04d45",
    "Snow-Covered Island": "5b2460a5-6ae5-4cad-ba94-1a9e98e6e4c0",
    "Snow-Covered Swamp": "d8239a86-7184-4005-ba1e-2dddcd756c47",
    "Snow-Covered Mountain": "ca9f660b-e07d-4f42-a46e-abd0ca72510c",
    "Snow-Covered Forest": "5f0d3be8-e63e-4ade-ae58-6b0c14f2ce6d",
    "Wastes": "05d24b0c-904a-46b6-b42a-96a4d91a0dd4",
    "Snow-Covered Wastes": "46a07b53-ff58-4bd6-80dd-ded2eb0e29a3",
    "Barry\u0027s Land": $barry
  }
  | {data: map_values([{layout: "normal", types: ["Land"], supertypes: ["Basic"],
      identifiers: {scryfallOracleId: .}}])}
' > "$dir/atomic.json"

jq --arg oracle "$oracle" --arg alias_id "$alias_id" --arg alias_art "$alias_art" \
  --arg singleton "$singleton" --arg singleton_id "$singleton_id" --arg singleton_image "$singleton_image" '
  def printing($oracle; $id; $art; $set; $number):
    {oracle_id: $oracle, id: $id, illustration_id: $art, set: $set, collector_number: $number,
      lang: "en", games: ["paper"], layout: "normal", released_at: "2024-01-01",
      set_name: "Fixture Set", border_color: "black",
      image_uris: {normal: "https://img.example/normal.jpg", art_crop: "https://img.example/art.jpg"}};
  [.lands | to_entries[] | .key as $key
    | (.value.choices[] | printing($key; .scryfall_id; .illustration_id; .set; .collector_number)),
      (.value.aliases | to_entries[] | select(.key != "mh3/439")
        | (.key | split("/")) as [$set, $number]
        | printing($key; .key; .value; $set; $number))]
  + [printing($oracle; $alias_id; $alias_art; "mh3"; "439")]
  | map(if .oracle_id == $oracle and .collector_number == "229" then .frame = "2015" else . end)
  | . + [(printing($singleton; $singleton_id; null; "eoe"; "204")
      | .set_name = "Edge of Eternities" | .released_at = "2025-08-01"
      | .image_uris = {normal: $singleton_image} | .finishes = ["nonfoil", "foil"])]
' "$catalog" > "$dir/bulk.json"

bulk_sha=$(sha256sum < "$dir/bulk.json")
fixture_catalog="$dir/fixture-catalog.json"
jq --arg sha "${bulk_sha%% *}" '
  .source |= (.scryfall_bulk_timestamp = null | .scryfall_bulk_sha256 = $sha)
' "$catalog" > "$fixture_catalog"

expect_failure() {
  local expected=$1
  shift
  if "$@" > "$dir/log" 2>&1; then
    echo "Unexpected success from $*" >&2
    exit 1
  fi
  if ! grep -Fq -- "$expected" "$dir/log"; then
    cat "$dir/log" >&2
    echo "Expected diagnostic $expected" >&2
    exit 1
  fi
}

source_check() {
  "$validator" source "$1" "$dir/atomic.json" "$dir/bulk.json"
}

generate() {
  SCRYFALL_DEFAULT_CARDS_FILE="$1" SCRYFALL_PRINTINGS_OUTPUT="$2" "$generator"
}

mutate_catalog() {
  jq --arg oracle "$oracle" --arg barry "$barry" --arg alias_id "$alias_id" --arg alias_art "$alias_art" \
    "$1" "$fixture_catalog" > "$dir/mutated-catalog.json"
}

source_check "$fixture_catalog"
expect_failure "Scryfall bulk SHA-256 mismatch" source_check "$catalog"
mutate_catalog 'del(.source.scryfall_bulk_sha256)'
expect_failure "Expected a 64-hex Scryfall bulk SHA-256" source_check "$dir/mutated-catalog.json"
mutate_catalog '.source.scryfall_bulk_sha256 = "a"'
expect_failure "Expected a 64-hex Scryfall bulk SHA-256" source_check "$dir/mutated-catalog.json"
mutate_catalog '.source.scryfall_bulk_sha256 += "\n"'
expect_failure "Expected a 64-hex Scryfall bulk SHA-256" source_check "$dir/mutated-catalog.json"
mutate_catalog 'del(.lands[$oracle])'
expect_failure "catalog launch membership mismatch" source_check "$dir/mutated-catalog.json"
mutate_catalog '.lands[$barry] = .lands[$oracle] | del(.lands[$oracle])'
expect_failure "catalog launch membership mismatch" source_check "$dir/mutated-catalog.json"
mutate_catalog '.lands[$oracle].choices[0].scryfall_id = $alias_id'
expect_failure "$oracle mh3/229: choice printing ID mismatch" source_check "$dir/mutated-catalog.json"
mutate_catalog '.lands[$oracle] |= (.aliases["mh3/439"] = .choices[1].illustration_id)'
expect_failure "$oracle mh3/439: alias illustration mismatch" source_check "$dir/mutated-catalog.json"

reject_bulk() {
  local sha
  sha=$(sha256sum < "$dir/mutated-bulk.json")
  jq --arg sha "${sha%% *}" '.source.scryfall_bulk_sha256 = $sha' \
    "$fixture_catalog" > "$dir/mutated-catalog.json"
  expect_failure "$1" "$validator" source "$dir/mutated-catalog.json" "$dir/atomic.json" "$dir/mutated-bulk.json"
}
cat "$dir/bulk.json" "$dir/bulk.json" > "$dir/mutated-bulk.json"
reject_bulk "expected one Scryfall bulk JSON array"
for mutation in '.collector_number = 229' '.set = "MH3"' '.games = "paper"'; do
  jq 'map(if .set == "mh3" and .collector_number == "229" then '"$mutation"' else . end)' \
    "$dir/bulk.json" > "$dir/mutated-bulk.json"
  case "$mutation" in
    .collector_number*) reject_bulk "$oracle mh3/229: choice expected one source row, found 0" ;;
    .set*) reject_bulk "$oracle mh3/229: choice expected lowercase set code" ;;
    .games*) reject_bulk "$oracle mh3/229: choice expected English paper normal single-face printing" ;;
  esac
done
jq '.data.Plains |= {"0": .[0]}' "$dir/atomic.json" > "$dir/mutated-atomic.json"
expect_failure "expected AtomicCards array for Plains" \
  "$validator" source "$fixture_catalog" "$dir/mutated-atomic.json" "$dir/bulk.json"

index="$dir/index.json"
generate "$dir/bulk.json" "$index"
jq -e --slurpfile catalog "$catalog" '
  . as $index
  | all($catalog[0].lands | to_entries[]; .key as $key
      | all(.value.choices[]; .scryfall_id as $id | any($index[$key][]; .id == $id)))
' "$index" >/dev/null
cmp "$catalog" "$dir/original-catalog.json"

mutate_catalog '
  .lands[$oracle] |= (.choices[1] |=
    (.collector_number = "439" | .scryfall_id = $alias_id | .illustration_id = $alias_art)
    | del(.aliases["mh3/439"]))
'
"$validator" renderer "$dir/mutated-catalog.json" "$index"
expect_failure "$oracle: repeated illustration" source_check "$dir/mutated-catalog.json"

edit_index() {
  jq --arg oracle "$oracle" '
    def selected: .collector_number == "229";
    .[$oracle] |= ('"$1"')
  ' "$index" > "$dir/mutated-index.json"
}
reject_index() {
  expect_failure "$oracle mh3/229: $1" "$validator" renderer "$catalog" "$dir/mutated-index.json"
}
edit_index 'map(select(selected | not))'
reject_index "expected one renderer row, found 0"
edit_index '. + map(select(selected))'
reject_index "expected one renderer row, found 2"
edit_index 'map(if selected then .id = "wrong" else . end)'
reject_index "printing ID mismatch"
edit_index 'map(if selected then del(.faces[0].normal) else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then del(.faces[0].art_crop) else . end)'
reject_index "unusable faces[0].art_crop URL"
edit_index 'map(if selected then .faces[0].normal = "https://errors.scryfall.com/soon.jpg" else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .faces[0].normal = "https://errors.scryfall.com/a/../soon.jpg" else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .set = "MH3" else . end)'
reject_index "expected one renderer row, found 0"
edit_index 'map(if selected then .faces |= ([{}] + .) else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .faces[0].normal = "https:///no-host.jpg" else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .faces[0].normal = "https://[:::]/normal.jpg" else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .faces[0].normal = "https://256.0.0.1/normal.jpg" else . end)'
reject_index "unusable faces[0].normal URL"
edit_index 'map(if selected then .faces[0].normal = "https://img.example:65535/normal.jpg" else . end)'
"$validator" renderer "$catalog" "$dir/mutated-index.json"
edit_index 'map(if selected then .faces[0].normal = "https://img.example:65536/normal.jpg" else . end)'
reject_index "unusable faces[0].normal URL"

jq --arg oracle "$oracle" '
  map(if .oracle_id == $oracle and .collector_number == "229" then del(.image_uris.normal) else . end)
' "$dir/bulk.json" > "$dir/bad-bulk.json"
expect_failure "$oracle mh3/229: unusable faces[0].normal URL" \
  generate "$dir/bad-bulk.json" "$dir/failed-index.json"
[[ ! -e $dir/failed-index.json ]]
[[ -z $(compgen -G "$dir/failed-index.json.*") ]]

cp "$index" "$dir/original-index.json"
singletons="$dir/index-singletons.json"
cp "$singletons" "$dir/original-singletons.json"

check_finish_tuples() {
  local land_id
  land_id=$(jq -r --arg oracle "$oracle" '.lands[$oracle].choices[] | select(.set == "mh3" and .collector_number == "229") | .scryfall_id' "$catalog")
  jq -e --arg oracle "$oracle" --arg id "$land_id" '
    [.[$oracle][] | select(.set == "mh3" and .collector_number == "229") | [.id, .frame]]
    == [[$id, "2015"]]
  ' "$index" >/dev/null
  jq -e --arg oracle "$singleton" --arg id "$singleton_id" --arg image "$singleton_image" '
    .[$oracle] | [.set, .collector_number, .id, .faces[0].normal] == ["eoe", "204", $id, $image]
      and has("frame") and .frame == null
  ' "$singletons" >/dev/null
}

check_finish_tuples
echo 'invalid JSON' > "$dir/unreadable-bulk.json"
generate "$dir/unreadable-bulk.json" "$index" > "$dir/log"
grep -Fq "Skipping generation" "$dir/log"
cmp "$index" "$dir/original-index.json"
cmp "$singletons" "$dir/original-singletons.json"

# Either catalog can be stale while its sibling already has the current schema.
jq -c 'map_values(map(del(.frame)))' "$index" > "$dir/legacy-index.json"
"$validator" renderer "$catalog" "$dir/legacy-index.json"
cp "$dir/legacy-index.json" "$index"
generate "$dir/bulk.json" "$index"
check_finish_tuples
cmp "$index" "$dir/original-index.json"
cmp "$singletons" "$dir/original-singletons.json"

jq -c 'map_values(del(.frame))' "$singletons" > "$dir/legacy-singletons.json"
cp "$dir/legacy-singletons.json" "$singletons"
generate "$dir/bulk.json" "$index"
check_finish_tuples
cmp "$index" "$dir/original-index.json"
cmp "$singletons" "$dir/original-singletons.json"

# An empty singleton index is stale even when the multiple index is current.
echo '{}' > "$singletons"
generate "$dir/bulk.json" "$index" > "$dir/log"
cmp "$singletons" "$dir/original-singletons.json"
cmp "$index" "$dir/original-index.json"
if grep -Fq "Generating $index..." "$dir/log"; then
  echo "Regenerated the current multiple-printing index" >&2
  exit 1
fi

# A current frame cannot mask a malformed singleton or finish metadata.
for mutation in '.faces = []' '.faces[0].orientation = null' '.frame_effects = [false]' \
  '.full_art = "false"' 'del(.collector_number)' '.frame = 2015' '.promo_types = [false]'; do
  jq -c --arg oracle "$singleton" '.[$oracle] |= ('"$mutation"')' \
    "$dir/original-singletons.json" > "$singletons"
  generate "$dir/bulk.json" "$index"
  cmp "$singletons" "$dir/original-singletons.json"
done
cmp "$index" "$dir/original-index.json"

# A rejected singleton candidate prevents either stale output from being replaced.
cp "$dir/legacy-index.json" "$index"
cp "$dir/legacy-singletons.json" "$singletons"
jq --arg oracle "$singleton" 'map(if .oracle_id == $oracle then .frame = 2015 else . end)' \
  "$dir/bulk.json" > "$dir/bad-singleton-bulk.json"
expect_failure "Invalid $singletons candidate" generate "$dir/bad-singleton-bulk.json" "$index"
cmp "$index" "$dir/legacy-index.json"
cmp "$singletons" "$dir/legacy-singletons.json"
generate "$dir/bulk.json" "$index"
check_finish_tuples

mkdir "$dir/bin"
export CURL_MARKER="$dir/curl-invoked"
cat > "$dir/bin/curl" <<'CURL'
#!/usr/bin/env bash
touch "$CURL_MARKER"
exit 1
CURL
chmod +x "$dir/bin/curl"
# Keep even a regressed fetch-before-reuse path's data directory temporary.
cd "$dir"
PATH="$dir/bin:$PATH" generate "$dir/absent-bulk.json" "$index"
[[ ! -e $CURL_MARKER && ! -e $dir/absent-bulk.json ]]
cmp "$index" "$dir/original-index.json"

reject_cached_index() {
  cp "$dir/mutated-index.json" "$dir/corrupt-before.json"
  expect_failure "$1" generate "$dir/unreadable-bulk.json" "$dir/mutated-index.json"
  cmp "$dir/mutated-index.json" "$dir/corrupt-before.json"
}
reject_cached_index "$oracle mh3/229: unusable faces[0].normal URL"
edit_index 'to_entries | map({key: (.key | tostring), value}) | from_entries'
reject_cached_index "renderer $oracle: expected a nonempty printing array"
cat "$index" "$index" > "$dir/mutated-index.json"
reject_cached_index "renderer index must contain exactly one JSON document"
jq '.unrelated = []' "$index" > "$dir/mutated-index.json"
reject_cached_index "renderer unrelated: expected a nonempty printing array"
for mutation in 'del(.set_name)' 'del(.border_color)' '.frame_effects = [false]' \
  '.full_art = "false"' '.faces = []' '.faces += [{orientation: null}]' '.faces[0].small = 42'; do
  jq --arg oracle "$oracle" '.unrelated = [.[$oracle][0] | '"$mutation"']' \
    "$index" > "$dir/mutated-index.json"
  reject_cached_index "renderer unrelated: invalid printing entry at row 0"
done
cmp "$catalog" "$dir/original-catalog.json"

if [[ $# -eq 2 ]]; then
  # Upgrade an index generated at the base SHA using the pinned real snapshot.
  jq -c . "$2" > "$dir/base-index.json"
  cp "$dir/base-index.json" "$dir/finish-index.json"
  generate "$1" "$dir/finish-index.json"
  jq -e --arg id "$singleton" '
    [ .[] | select(.oracle_id == $id and (.games | index("paper"))) ] |
    length == 1 and .[0].name == "Seedship Agrarian" and (.[0].finishes | index("foil")) != null
  ' "$1" >/dev/null
  jq -e --arg id "$singleton" 'has($id) | not' "$dir/finish-index.json" >/dev/null
  jq -e --arg id "$singleton" '
    .[$id] | .set == "eoe" and .collector_number == "204"
      and .id == "2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2"
      and (.faces[0].normal | contains("/2fc7946d-37b0-4dc8-9daa-8d2204d8e4d2.jpg"))
      and .finishes == ["nonfoil", "foil"] and (.games | index("paper")) != null
  ' "$dir/finish-index-singletons.json" >/dev/null
  jq -c 'map_values(map(del(.finishes, .promo_types, .games, .frame)))' "$dir/finish-index.json" > "$dir/art-only-index.json"
  cmp "$dir/base-index.json" "$dir/art-only-index.json"
  jq -e '
    [ .[][] ] as $rows
    | any($rows[]; .id == "39704000-65d3-4d39-849e-a3b617376bbc"
        and .set == "cmm" and .collector_number == "286"
        and (.games | index("paper")) and (.finishes | index("foil"))
        and (.finishes | index("nonfoil")))
      and any($rows[]; .id == "51df7137-8bfc-4140-b436-88834bd78b73"
        and .set == "fin" and .collector_number == "547"
        and (.promo_types | index("surgefoil")) and .finishes == ["foil"])
      and all($rows[]; (.set != "plst" or .collector_number != "UMA-163")
        and (.set != "fin" or .collector_number != "72"))
  ' "$dir/finish-index.json" >/dev/null
fi

echo "Basic-land art self-test passed."
