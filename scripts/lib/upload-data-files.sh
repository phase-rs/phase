#!/usr/bin/env bash
# Upload every data-files.json entry to R2, brotli-compressed, bounded-parallel.
#
# Usage: upload-data-files.sh <manifest> <source-dir> <r2-key-prefix> <work-dir> <wrangler command...>
#   e.g. upload-data-files.sh data-files.json client/public phase-rs-data/staging "$BRDIR" npx wrangler
# Env:   BEST_EFFORT_DATA_FILES  space-separated entries that may be absent (warned, skipped)
#        DATA_UPLOAD_JOBS        concurrent uploads (default 8)
#
# The single authority for the manifest upload in deploy.yml and release.yml.
# Sequential `wrangler r2 object put` costs ~2-3 s per file (deploy 112-177 s
# and release 65-124 s for ~50-60 puts); the manifest's per-locale art shards
# would add ~5 minutes sequentially and push release past its 90-minute
# limit (phase-rs/phase#11920). Fail-closed: a missing non-best-effort file
# or a duplicate entry fails before anything is uploaded, and any failed
# compression or upload fails the run (xargs exits 123). Duplicates are
# rejected because two workers given the same entry share "$work/$f.br": one
# worker's `>` truncates it while the other's upload reads it.
#
# Tests: scripts/lib/upload_data_files_tests.py (CI step "R2 data upload helper tests").
set -euo pipefail

if [ "${1:-}" = "--one" ]; then
  # Worker: one manifest entry, re-invoked by the driver below through xargs.
  # Only a best-effort file can be absent here; the presence pass already
  # warned about it.
  shift
  f="$1" source="$2" prefix="$3" work="$4"
  shift 4
  [ -f "$source/$f" ] || exit 0
  brotli -q 9 -c "$source/$f" > "$work/$f.br" || { echo "::error::Compressing $source/$f failed"; exit 1; }
  if ! log=$("$@" r2 object put "$prefix/$f" --file "$work/$f.br" --remote --content-type application/json --content-encoding br --cache-control "public, max-age=60, must-revalidate" 2>&1); then
    printf '%s\n' "$log"
    echo "::error::Uploading $source/$f to $prefix/$f failed"
    exit 1
  fi
  echo "Uploaded $prefix/$f"
  exit 0
fi

[ "$#" -ge 5 ] || { echo "usage: $0 <manifest> <source-dir> <r2-key-prefix> <work-dir> <wrangler command...>" >&2; exit 2; }
manifest="$1" source="$2" prefix="$3" work="$4"
shift 4

is_best_effort() {
  case " ${BEST_EFFORT_DATA_FILES:-} " in
    *" $1 "*) return 0 ;;
    *) return 1 ;;
  esac
}

# Every required file must exist and appear once before anything is uploaded;
# each missing or duplicate entry is named.
missing=0
while IFS= read -r f; do
  [ -f "$source/$f" ] && continue
  if is_best_effort "$f"; then
    echo "::warning::Best-effort data file $source/$f was not generated; skipping upload"
  else
    echo "::error::Expected data file $source/$f was not generated"
    missing=1
  fi
done < <(jq -r '.[]' "$manifest")
while IFS= read -r f; do
  echo "::error::Duplicate entry $f in $manifest"
  missing=1
done < <(jq -r 'group_by(.)[] | select(length > 1) | .[0]' "$manifest")
[ "$missing" = 0 ]

jq -r '.[]' "$manifest" \
  | xargs -r -d '\n' -P "${DATA_UPLOAD_JOBS:-8}" -I{} bash "${BASH_SOURCE[0]}" --one {} "$source" "$prefix" "$work" "$@"
