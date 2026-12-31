#!/usr/bin/env bash
# Refuse to build a web bundle from a stale locale card-art layout.
#
# Usage: require-locale-art-shards.sh <bundled|external> <manifest> <public-dir>
#   e.g. bash scripts/lib/require-locale-art-shards.sh bundled data-files.json client/public
#
# gen-scryfall-locale-images.sh publishes the per-oracle shards
# (scryfall-images.v2.<lng>.shard-<p>.json) to the public dir and keeps the
# whole maps (scryfall-images.v2.<lng>.json, 35-47 MB each) unpublished. A
# checkout that has not re-run it since still holds the whole maps there and
# has no shards. Fails, naming every offending file, when:
#   - any whole map remains in <public-dir> (both modes). It is no manifest
#     entry, so nothing strips it from dist: Cloudflare Pages rejects it at its
#     25 MiB file cap, only at the very end of a deploy, and a self-hosted image
#     carries it as dead data.
#   - bundled mode only: a locale art shard declared in <manifest> is missing
#     from <public-dir>. A bundle that serves the shards itself would otherwise
#     deploy, answer every shard request with index.html, and never localize
#     the art. External mode reads the shards from DATA_BASE_URL instead.
#
# Callers: scripts/deploy-cf.sh (bundled), scripts/build-selfhost-web.sh
# (external), each before its build. Runs on macOS bash 3.2 (deploy-cf.sh).
# Tests: scripts/lib/require_locale_art_shards_tests.py.
set -euo pipefail

[ "$#" -eq 3 ] || { echo "usage: $0 <bundled|external> <manifest> <public-dir>" >&2; exit 2; }
mode="$1" manifest="$2" public="$3"
case "$mode" in
  bundled | external) ;;
  *) echo "usage: $0 <bundled|external> <manifest> <public-dir>" >&2; exit 2 ;;
esac

problems=0

shopt -s nullglob
for map in "$public"/scryfall-images.v2.??.json; do
  echo "ERROR: stale whole locale card-art map $map (no longer published; it would ship in the bundle)" >&2
  problems=$((problems + 1))
done
shopt -u nullglob

if [ "$mode" = bundled ]; then
  entries=$(jq -r '.[]' "$manifest")
  while IFS= read -r f; do
    case "$f" in
      scryfall-images.v2.*.shard-*.json)
        if [ ! -f "$public/$f" ]; then
          echo "ERROR: missing locale card-art shard $public/$f (declared in $manifest)" >&2
          problems=$((problems + 1))
        fi
        ;;
    esac
  done <<< "$entries"
fi

if [ "$problems" -gt 0 ]; then
  echo "  The locale card art in $public predates its per-oracle shards." >&2
  echo "  Run ./scripts/gen-scryfall-locale-images.sh, then re-run this build." >&2
  exit 1
fi
