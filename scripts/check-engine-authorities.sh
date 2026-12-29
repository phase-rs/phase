#!/usr/bin/env bash
# Diff-based gate: new engine code must go through the single-authority
# helpers instead of poking at raw state the authority encapsulates.
#
# Existing offenders are frozen in amber — this check only flags *newly
# added* offending lines in the diff (same mechanism as
# check-parser-combinators.sh). A line moved within the gate's view (its scope
# minus SCOPE_EXCLUDES) is not added; the added-line set comes from
# scripts/lib/added-lines.py.
#
# Pattern families:
#   (A) Raw keyword queries: `.keywords.contains(` / `.keywords.iter(`.
#       Battlefield objects' post-layer `obj.keywords` happens to be correct,
#       but the same query against a hand/graveyard/exile object silently
#       misses off-zone grants. The authorities in game/keywords.rs make the
#       choice explicit:
#           keywords::has_keyword / has_keyword_kind            (object-scoped)
#           keywords::object_has_effective_keyword_kind          (state-scoped,
#               consults off_zone_characteristics — required for anything that
#               can run on a non-battlefield object)
#
#   (B) Raw zone mutation: the movers in game/zones.rs, direct writes to the
#       zone containers, and direct `GameObject::zone` assignment. Any of these
#       skips replacement consultation, `ZoneChanged`, triggers, and draw
#       bookkeeping. Gameplay zone changes go through zone_pipeline.
#       Unlike (A), this section is FULL-TREE, not diff-only: every classified
#       site requires a nonempty `allow-raw-zone:` annotation. See
#       scripts/zone_authority_census.py.
#
# Exempt: lines (or the line immediately above) with
#     // allow-raw-authority: <reason>      (A)
#     // allow-raw-zone: <reason>           (B)
#     // allow-raw-event-referent: <reason> (E)
#   (E) Raw event-context referent reads: resolve_event_context_target(s) /
#       resolve_event_context_target_for_event_or_state outside game/targeting.rs.
#       An instruction that affects an event referent binds it through
#       targeting::affected_event_context_target / resolve_event_referent (CR 400.7).
#       A diff ratchet on these named APIs, not a proof of complete routing.
#       Its view is SCOPE minus EVENT_REFERENT_EXCLUDES (only the authority
#       itself), not the keyword exemptions.
#   (F) Engine routes: code that bypasses the one route for a static scan, an
#       effect handler, an effect error, a filter answer, a cost, a zone-change
#       approval, a replacement delivery, a pause, or a post-replacement
#       continuation. FULL-TREE: each remaining site is a row of
#       scripts/engine-routes/<rule>.tsv. A site with no row fails, and so does
#       a row whose site is gone. See scripts/engine_route_census.py.
#
# Allowed files (the authorities themselves and the layer/copy machinery that
# must read raw keyword state): see SCOPE_EXCLUDES below.
#
# Usage:
#   scripts/check-engine-authorities.sh [base-ref]
#
# Default base-ref is the merge-base with origin/main. In CI, pass the PR
# target branch's SHA explicitly.
#
# Exit status:
#   0  no violation found.
#   1  a violation found, in any section.
#   1  the added-line helper's own test suite (scripts/lib/added_lines_tests.py)
#      failed; no verdict.
#   2  the added-line helper (scripts/lib/added-lines.py) could not read the
#      diff; no verdict.
#   2  the base ref does not resolve to a commit; no verdict.

set -euo pipefail
# shellcheck source=scripts/lib/added-lines.sh
. "$(dirname "$0")/lib/added-lines.sh"

BASE="${1:-$(git merge-base origin/main HEAD 2>/dev/null || echo HEAD~1)}"
added_lines_require_base "$BASE"
SCOPE=(crates/engine/src crates/phase-ast/src crates/phase-parser/src)
# Files allowed to touch raw keyword state: the authority module, the layer
# engine that computes `obj.keywords`, and copy machinery that snapshots
# characteristics wholesale. These files are outside the gate's view, so a line
# moved out of one into a checked file is checked.
SCOPE_EXCLUDES=(
    ':(exclude)**/*.md'
    ':(exclude)crates/engine/src/game/keywords.rs'
    ':(exclude)crates/engine/src/game/layers.rs'
    ':(exclude)crates/engine/src/game/game_object.rs'
    ':(exclude)crates/engine/src/game/effects/become_copy.rs'
    ':(exclude)crates/engine/src/game/effects/token_copy.rs'
)
# (E) has its own view: only the referent authority is outside it, so the
# keyword exemptions above never hide a raw referent read.
EVENT_REFERENT_EXCLUDES=(
    ':(exclude)**/*.md'
    ':(exclude)crates/engine/src/game/targeting.rs'
)

# Pre-commit hook mode: only check staged changes (mirrors
# check-parser-combinators.sh) so another agent's unstaged work isn't flagged.
DIFF_MODE=""
if [ -n "${GIT_INDEX_FILE:-}" ] || [ "$BASE" = "$(git rev-parse HEAD 2>/dev/null)" ]; then
    DIFF_MODE="--cached"
fi

# (A) Raw keyword queries.
FORBIDDEN_KEYWORD_QUERY='\.keywords\.(contains|iter)\('

# (E) Raw event-context referent reads, outside the referent authority.
FORBIDDEN_EVENT_REFERENT='resolve_event_context_target(s|_for_event_or_state)?\('

FAIL=0
report_keyword=""
report_event_referent=""

filter_allow_annotation() {
    local file="$1" candidates="$2" marker="${3:-allow-raw-authority}" added="" rec ln text prev
    while IFS= read -r rec; do
        [ -z "$rec" ] && continue
        ln="${rec%%$'\t'*}"; text="${rec#*$'\t'}"
        case "$text" in *"$marker"*) continue ;; esac
        if [ "$ln" -gt 1 ]; then
            prev=$(added_lines_text_at "$file" "$((ln - 1))")
            case "$prev" in *"$marker"*) continue ;; esac
        fi
        added="${added}${text}
"
    done <<< "$candidates"
    printf '%s' "${added%$'\n'}"
}

# NB: no early exit on an empty diff — section (B) is full-tree and must run
# even when this change touched no engine source.
files=$(git diff $DIFF_MODE --name-only "$BASE" -- "${SCOPE[@]}" "${SCOPE_EXCLUDES[@]}" 2>/dev/null || true)
if [ -n "$files" ]; then
    added_lines_load $DIFF_MODE "$BASE" -- "${SCOPE[@]}" "${SCOPE_EXCLUDES[@]}"
fi

while IFS= read -r file; do
    [ -f "$file" ] || continue

    kept=$(added_lines_for "$file" | grep -E $'^[0-9]+\t[^+]' || true)
    if [ -z "$kept" ]; then
        continue
    fi

    keyword_hits=$(added_lines_grep "$kept" "$FORBIDDEN_KEYWORD_QUERY") || exit 2
    keyword_clean=$(filter_allow_annotation "$file" "$keyword_hits")
    if [ -n "$keyword_clean" ]; then
        report_keyword="${report_keyword}
  ${file}:"
        while IFS= read -r line; do
            report_keyword="${report_keyword}
    ${line}"
        done <<< "$keyword_clean"
        FAIL=1
    fi
done <<< "$files"

referent_files=$(git diff $DIFF_MODE --name-only "$BASE" -- "${SCOPE[@]}" "${EVENT_REFERENT_EXCLUDES[@]}" 2>/dev/null || true)
if [ -n "$referent_files" ]; then
    added_lines_load $DIFF_MODE "$BASE" -- "${SCOPE[@]}" "${EVENT_REFERENT_EXCLUDES[@]}"
fi

while IFS= read -r file; do
    [ -f "$file" ] || continue

    kept=$(added_lines_for "$file" | grep -E $'^[0-9]+\t[^+]' || true)
    if [ -z "$kept" ]; then
        continue
    fi

    referent_hits=$(added_lines_grep "$kept" "$FORBIDDEN_EVENT_REFERENT") || exit 2
    referent_clean=$(filter_allow_annotation "$file" "$referent_hits" allow-raw-event-referent)
    if [ -n "$referent_clean" ]; then
        report_event_referent="${report_event_referent}
  ${file}:"
        while IFS= read -r line; do
            report_event_referent="${report_event_referent}
    ${line}"
        done <<< "$referent_clean"
        FAIL=1
    fi
done <<< "$referent_files"

if [ -n "$report_event_referent" ]; then
    cat >&2 <<EOF
ERROR: New engine code reads an event-context referent raw.

(E) An instruction that affects "it" / "that creature" from a trigger event
binds it through targeting::affected_event_context_target (singular),
targeting::bound_event_referent_objects (batch) or targeting::resolve_event_referent,
so a referent that became a new object (CR 400.7) is not affected.

Forbidden in added lines (diff vs ${BASE}):
${report_event_referent}

An information read (CR 608.2h) or a player referent may annotate the line with:

    // allow-raw-event-referent: <one-line reason>

EOF
fi

if [ -n "$report_keyword" ]; then
    cat >&2 <<EOF
ERROR: New engine code bypasses a single-authority helper.

(A) Raw keyword query — use the authorities in game/keywords.rs:
    obj.keywords.contains(&kw)        ->  keywords::has_keyword(obj, &kw)
    obj.keywords.iter().any(...)      ->  keywords::has_keyword_kind(obj, kind)
    (anything that can run on a non-battlefield object)
                                      ->  keywords::object_has_effective_keyword_kind(state, id, kind)
Raw queries silently miss off-zone keyword grants for hand/graveyard/exile
objects — the state-scoped authority is the only variant that consults
off_zone_characteristics.

Forbidden in added lines (diff vs ${BASE}):
${report_keyword}

If a use is genuinely structural (layer engine internals, characteristic
snapshots), annotate the line with:

    // allow-raw-authority: <one-line reason>

EOF
fi

# (B0) The census scanner's own seam suite. Gates (B) and (C) both stand on
# `strip_noncode` in zone_authority_census.py; a lexer regression there would
# not fail those gates — it would silently mis-scope them (a swallowed hit
# reads as migration progress). So the suite that pins the lexer runs here,
# ahead of the gates it protects.
if ! python3 "$(dirname "$0")/zone_authority_census_tests.py"; then
    FAIL=1
fi

# (B) Raw zone mutation — full-tree hard gate requiring explicit annotations.
if ! python3 "$(dirname "$0")/zone_authority_census.py" --check; then
    FAIL=1
fi

# (C) Draw replacement-definition producers — exact-match freeze.
# Plan 03 gives every `ReplacementEvent::Draw` definition an explicit CR 121.2
# scope (instruction-count vs individual-draw) assigned at construction. A
# producer the rewrite misses would silently take a default scope, so the set of
# producers is frozen here. The corpus half of this census needs the generated
# card-data and therefore runs in the card-data CI job, not this one.
#
# SCOPE: the whole cargo workspace — every `crates/*/src`, 13 crates today,
# globbed rather than enumerated so crate #14 is in scope the day it lands. This
# was 3 hand-named crates until the raw-string branch in `strip_noncode` (#5704)
# lifted the scanner ceiling a workspace-wide scan used to hit (`CensusError:
# crates/draft-wasm/src/suggest.rs:437: brace tracking desynced`).
#
# The census scans the complete workspace. phase-ai builds
# `ReplacementDefinition`s with the same constructor and struct-literal idioms
# this census matches, just never with `Draw`.
#
# Outside the workspace, and NOT scanned: `client/src-tauri` and
# `lobby-worker/broker-wasm` (Cargo `exclude`; 4 `.rs` files, zero mentions of
# `ReplacementEvent`). `client/src-tauri` also grows a gitignored `target/` on any
# local Tauri build, which an rglob would descend into — making the scanned
# population depend on whether a developer had run one.
if ! python3 "$(dirname "$0")/draw_replacement_census.py" --producers --check; then
    FAIL=1
fi

# (F0) The route census's own suite: a rule that can no longer fail would read
# as migration progress, as in (B0).
if ! python3 "$(dirname "$0")/engine_route_census_tests.py"; then
    FAIL=1
fi

# (F) Engine routes: full-tree lists of the code that still bypasses the one
# route for a kind of change. See scripts/engine_route_census.py.
if ! python3 "$(dirname "$0")/engine_route_census.py" --check; then
    FAIL=1
fi

exit "$FAIL"
