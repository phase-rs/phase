#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
SETS_DIR="$REPO_ROOT/data/mtgjson/sets"
SET_LIST="$REPO_ROOT/data/mtgjson/SetList.json"
# shellcheck source=scripts/lib/mtgjson-fetch.sh
source "$SCRIPT_DIR/lib/mtgjson-fetch.sh"

mkdir -p "$SETS_DIR"

if [ ! -f "$SET_LIST" ]; then
  echo "ERROR: SetList.json not found at $SET_LIST" >&2
  exit 1
fi

if ! command -v jq >/dev/null 2>&1; then
  echo "ERROR: jq is required to extract token set codes from SetList.json" >&2
  exit 1
fi

CODES=()
# NOTE: temp file, not process substitution (`< <(...)`): Git Bash on Windows
# may lack /dev/fd, which aborts the substitution with an empty code list and
# silently yields a 28-preset token catalog downstream.
CODES_TMP="$(mktemp)"
trap 'rm -f "$CODES_TMP"' EXIT
# tokenSetCode can name a legacy token pseudo-set that MTGJSON no longer
# publishes as its own file; the parent set file already carries data.tokens.
# tr strips the \r that Windows jq appends to every line — a code with a
# trailing \r malforms the download URL (curl exit 3: "URL rejected") for
# every set, and the resulting .missing markers then mask the retries.
jq -r '(reduce .data[].code as $code ({}; .[$code] = true)) as $known_codes
  | .data[]
  | select(.tokenSetCode != null and .tokenSetCode != "")
  | .code, (.tokenSetCode | select($known_codes[.]))' "$SET_LIST" | tr -d '\r' | sort -u > "$CODES_TMP"
while IFS= read -r code; do
  CODES+=("$code")
done < "$CODES_TMP"
rm -f "$CODES_TMP"

if [ "${#CODES[@]}" -eq 0 ]; then
  echo "No token-bearing set codes found in SetList.json."
  exit 0
fi

FORCE="${PHASE_REFRESH_MTGJSON:-0}"
DOWNLOADED=0
SKIPPED=0
FAILED=0

for CODE in "${CODES[@]}"; do
  DEST="$SETS_DIR/$CODE.json"
  MISSING="$DEST.missing"
  if [ -f "$DEST" ] && [ "$FORCE" != "1" ]; then
    SKIPPED=$((SKIPPED + 1))
    continue
  fi
  if [ -f "$MISSING" ] && [ "$FORCE" != "1" ]; then
    SKIPPED=$((SKIPPED + 1))
    continue
  fi
  rm -f "$MISSING"

  if mtgjson_download "$CODE.json" "$DEST"; then
    DOWNLOADED=$((DOWNLOADED + 1))
  else
    touch "$MISSING"
    echo "Warning: failed to download $CODE.json" >&2
    FAILED=$((FAILED + 1))
  fi
  # Throttle the sweep so mtgjson doesn't reset later connections.
  mtgjson_rate_limit
done

echo "Token sets: downloaded $DOWNLOADED, skipped $SKIPPED, failed $FAILED"
