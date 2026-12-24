#!/usr/bin/env bash
set -euo pipefail

# phase.rs onboarding bootstrap.
#
# Two axes:
#
#   Mode axis — what gets fetched/built:
#     * Full mode (default): everything an interactive human dev needs to run
#       the app in a browser, including the five Scryfall sidecars —
#       image/printing data and the set-icon catalog — consumed at runtime by
#       the React frontend.
#     * Agent mode (--agent, env PHASE_SETUP_AGENT=1): skips the Scryfall
#       sidecars. They are runtime-only image data — no Rust or frontend test
#       depends on them (the one vitest test that names them mocks `fetch`).
#       Use this for LLM-driven contributors running the docs/AI-CONTRIBUTOR.md
#       developer track — saves a multi-hundred-MB Scryfall bulk download with
#       zero impact on cargo / clippy / test / gen-card-data / coverage signal.
#
#   Build axis — whether to eagerly build WASM + card-data:
#     * Tilt mode (default when `tilt` is on PATH): skips the eager builds
#       because `tilt up` rebuilds both via the `wasm` and `card-data`
#       resources on first start. Avoids fighting Tilt for the cargo target
#       lock the moment the user starts the dev loop.
#     * Manual mode (--no-tilt or PHASE_SETUP_NO_TILT=1, or simply no `tilt`
#       on PATH): runs `build-wasm.sh` + `gen-card-data.sh` inline so the repo
#       is test-ready without Tilt.
#
# Caddy/SSL is intentionally NOT invoked — it's only needed for LAN HTTPS
# (WebRTC P2P guesting) and is gated behind `tilt up -- https`. See
# scripts/setup-ssl.sh + Caddyfile if you want it.

NO_TILT="${PHASE_SETUP_NO_TILT:-0}"
AGENT="${PHASE_SETUP_AGENT:-0}"
for arg in "$@"; do
  case "$arg" in
    --no-tilt)         NO_TILT=1 ;;
    --agent|--no-scryfall) AGENT=1 ;;
    -h|--help)
      sed -n '3,30p' "$0" | sed 's/^# \{0,1\}//'
      exit 0
      ;;
    *)
      echo "unknown arg: $arg" >&2
      echo "  --agent             skip Scryfall image sidecars (LLM contributor mode)" >&2
      echo "  --no-tilt           skip Tilt detection; eager-build WASM + card-data" >&2
      echo "  -h, --help          this message" >&2
      exit 2
      ;;
  esac
done

# Normalize env-var booleans so PHASE_SETUP_AGENT=true / yes / on all work,
# not just the literal "1".
for var in NO_TILT AGENT; do
  case "$(eval echo \$$var)" in
    1|true|TRUE|yes|YES|on|ON) eval "$var=1" ;;
    *)                          eval "$var=0" ;;
  esac
done

# Agent mode means "produce the data files cargo coverage / semantic-audit /
# integration tests need, on a one-shot basis." The Tilt skip-eager-builds
# optimization assumes the user is about to run `tilt up` and would otherwise
# fight Tilt for the cargo target lock — neither is true for an LLM
# contributor. Force NO_TILT in agent mode so card-data.json is guaranteed to
# exist when setup.sh exits.
if [ "$AGENT" = 1 ]; then
  NO_TILT=1
fi

echo "=== phase.rs Setup ==="
if [ "$AGENT" = 1 ]; then
  echo "    (mode: agent — Scryfall image fetchers skipped)"
fi
echo ""

# --- Preflight: hard tools ---
# curl is required by gen-card-data.sh, fetch-comp-rules.sh, and every
# gen-scryfall-*.sh — preflight here so missing-curl fails with a tidy
# message instead of a deep stack trace from inside a child script.
missing=()
for tool in cargo pnpm jq curl; do
  command -v "$tool" >/dev/null 2>&1 || missing+=("$tool")
done
if [ "${#missing[@]}" -ne 0 ]; then
  echo "ERROR: missing required tools: ${missing[*]}" >&2
  echo "  cargo: https://rustup.rs/" >&2
  echo "  pnpm:  https://pnpm.io/installation" >&2
  echo "  jq:    https://stedolan.github.io/jq/" >&2
  echo "  curl:  preinstalled on macOS/Linux; Windows: winget install cURL.cURL" >&2
  exit 1
fi

# --- Preflight: pnpm major must match client/package.json's packageManager ---
# pnpm >= 10 stopped reading the "pnpm" field in package.json. Running it in
# client/ silently drops that file's `pnpm.overrides` (the supply-chain pins for
# serialize-javascript, ws, brace-expansion, postcss, …) from pnpm-lock.yaml,
# writes a stray client/pnpm-workspace.yaml, and then fails `pnpm install` with
# ERR_PNPM_IGNORED_BUILDS because `onlyBuiltDependencies` is ignored too. That
# leaves a dirty tree and a lockfile that would ship without its security
# overrides, so treat a major mismatch as fatal.
#
# The check resolves pnpm from client/, not from here: `packageManager` is
# directory-scoped, so corepack and pnpm >= 10 pick it up only when the working
# directory is under client/. The root can legitimately resolve a different,
# newer pnpm while client/ resolves the pin — measuring the root would reject
# that valid setup before installing anything. See scripts/lib/pnpm-preflight.sh.
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=scripts/lib/pnpm-preflight.sh
source "$SCRIPT_DIR/lib/pnpm-preflight.sh"
pnpm_preflight_check client || exit 1

# --- Preflight: soft tool (tilt-dev/tilt, NOT other CLIs named "tilt") ---
# Multiple unrelated binaries ship as `tilt` (e.g. Go template tools). The
# tilt-dev/tilt binary is the only one whose help text references the
# `Tiltfile` manifest, which has been the stable identifier across every
# release since 0.x. Use that as a positive identity check — `command -v
# tilt` alone is not sufficient.
USE_TILT=0
if [ "$NO_TILT" != 1 ] && command -v tilt >/dev/null 2>&1; then
  if tilt --help 2>&1 | grep -q "Tiltfile"; then
    USE_TILT=1
  else
    echo "Note: found a 'tilt' binary on PATH but it isn't tilt-dev/tilt"
    echo "      ('Tiltfile' not mentioned in --help). Falling back to inline"
    echo "      WASM + card-data build. Install from https://tilt.dev if you"
    echo "      want the watched-rebuild dev loop."
  fi
fi

FAIL=0

# --- Scryfall sidecars (skipped in agent mode) ---
# These are runtime-only image data for the React frontend. No Rust or vitest
# test depends on them — see docs/AI-CONTRIBUTOR.md and CLAUDE.md.
if [ "$AGENT" = 1 ]; then
  echo "Step 1: Skipping Scryfall sidecars (agent mode)."
else
  echo "Step 1: Fetching Scryfall sidecars (parallel)..."
  ./scripts/gen-scryfall-images.sh         & PID_IMAGES=$!
  ./scripts/gen-scryfall-token-images.sh   & PID_TOKEN_IMAGES=$!
  ./scripts/gen-scryfall-printings.sh      & PID_PRINTINGS=$!
  # Locale card-art shards (projected from maps kept in data/scryfall-locale-images).
  # Sourced from MTGJSON rather than Scryfall bulk, but
  # the same category of artifact: runtime-only frontend image data, needed
  # only when a non-English UI language is selected.
  ./scripts/gen-scryfall-locale-images.sh  & PID_LOCALE_IMAGES=$!
  # Set-icon catalog (icon_svg_uri + release dates) for the draft/Sealed set
  # picker — metadata that drives set-icon images. Fetched from the small
  # /sets endpoint, not the bulk download.
  ./scripts/gen-scryfall-sets.sh           & PID_SETS=$!

  wait $PID_IMAGES        || FAIL=1
  wait $PID_TOKEN_IMAGES  || FAIL=1
  wait $PID_PRINTINGS     || FAIL=1
  wait $PID_LOCALE_IMAGES || FAIL=1
  wait $PID_SETS          || FAIL=1
  if [ $FAIL -ne 0 ]; then
    echo "ERROR: Scryfall sidecar fetch failed." >&2
    exit 1
  fi
fi

# Comprehensive Rules — gitignored, non-fatal on failure. The fetch is a no-op
# when the local copy is already the edition pinned in docs/MagicCompRules.edition.
if ! ./scripts/check-cr-edition.sh >/dev/null 2>&1; then
  echo ""
  echo "Fetching MTG Comprehensive Rules (local dev reference only)..."
  ./scripts/fetch-comp-rules.sh --force || {
    echo "  (skipped — run ./scripts/fetch-comp-rules.sh later)"
    ./scripts/check-cr-edition.sh || :
  }
fi

# --- Frontend deps (parallel-safe with cargo work below) ---
echo ""
echo "Step 2: Installing frontend dependencies..."
(cd client && pnpm install) &
PID_PNPM=$!

# The lobby worker is a separate npm project (its own package-lock.json), and
# Tilt's 'lobby-worker' resource runs `npm run dev` from it. Without this the
# resource comes up red on a fresh clone and deck URL import stays broken.
# Guarded on presence for the same reason release.yml guards its deploy job:
# commits older than the Worker have no lobby-worker/, and setup must not hard
# fail there.
PID_WORKER=""
if [ -d lobby-worker ]; then
  (cd lobby-worker && npm install) &
  PID_WORKER=$!
fi

# --- Card-data + WASM ---
if [ "$USE_TILT" = 1 ]; then
  echo ""
  echo "Step 3: Tilt detected — skipping eager WASM + card-data build."
  echo "        \`tilt up\` will run both on first start via the"
  echo "        'wasm' and 'card-data' resources."
else
  echo ""
  echo "Step 3: Building WASM + card-data (parallel)..."
  ./scripts/gen-card-data.sh & PID_CARDS=$!
  ./scripts/build-wasm.sh    & PID_WASM=$!

  wait $PID_CARDS || FAIL=1
  wait $PID_WASM  || FAIL=1
fi

wait $PID_PNPM || FAIL=1
if [ -n "$PID_WORKER" ]; then
  wait $PID_WORKER || FAIL=1
fi
if [ $FAIL -ne 0 ]; then
  echo "ERROR: setup step failed (see logs above)." >&2
  exit 1
fi

# --- Git hooks ---
echo ""
echo "Step 4: Configuring git hooks..."
git config --local include.path ../.gitconfig

echo ""
echo "Done!"
echo ""
if [ "$AGENT" = 1 ]; then
  echo "Agent mode complete. cargo / clippy / test-engine / gen-card-data /"
  echo "coverage / semantic-audit are all dev-ready. See docs/AI-CONTRIBUTOR.md."
elif [ "$USE_TILT" = 1 ]; then
  echo "Next: run \`tilt up\` to start the dev loop (wasm + card-data + frontend)."
  echo "      Add \`-- server\` / \`-- test\` / \`-- lint\` to start optional groups."
else
  echo "Next: run \`cd client && pnpm dev\` to start the dev server."
fi
echo ""
echo "Optional: LAN HTTPS / WebRTC P2P guesting requires a Caddy reverse proxy."
echo "          See scripts/setup-ssl.sh, then \`tilt up -- https\`. Not needed for"
echo "          single-machine dev."
