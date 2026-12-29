#!/usr/bin/env bash
# Real diff-gate fixture seams for the move-aware added-line set
# (scripts/lib/added-lines.py), under macOS bash 3.2. Each case commits a change
# in a throwaway repo and runs a copy of the real gate against its base commit:
# a verbatim move passes, a planted line in the same diff is still listed (the
# reach guard), and a line moved out of a file the gate excludes is checked.
# No cargo and no lane index mutations. Tilt runs this suite.
set -uo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# A caller may be a pre-commit hook. Never let its git environment redirect
# fixture writes to the lane's index, worktree, refs, object database or config,
# or turn the gates' `:(exclude)**/...` globs into literal pathspecs.
unset GIT_INDEX_FILE GIT_DIR GIT_WORK_TREE GIT_PREFIX GIT_COMMON_DIR
unset GIT_OBJECT_DIRECTORY GIT_ALTERNATE_OBJECT_DIRECTORIES
unset GIT_CONFIG_PARAMETERS GIT_CONFIG_COUNT
unset GIT_LITERAL_PATHSPECS GIT_GLOB_PATHSPECS GIT_NOGLOB_PATHSPECS GIT_ICASE_PATHSPECS
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
BASH_BIN=/bin/bash
PASS=0
FAIL=0
FIXTURE=""
BASE=""
GATE=""
OUT=""
RC=0
FIXTURES=()
cleanup() {
    local dir
    for dir in "${FIXTURES[@]}"; do rm -rf "$dir"; done
}
trap cleanup EXIT
ok() { printf '  ok: %s\n' "$1"; PASS=$((PASS + 1)); }
fail() { printf '  FAIL: %s\n%s\n' "$1" "$OUT" >&2; FAIL=$((FAIL + 1)); }
expect_rc() { if [ "$RC" -eq "$2" ]; then ok "$1"; else fail "$1 (exit $RC, expected $2)"; fi; }
expect_out() { if [[ "$OUT" == *"$2"* ]]; then ok "$1"; else fail "$1 (missing $2)"; fi; }
# The lines a gate lists under its report header, without the help text around
# them: every non-blank line between the header and the next blank line.
listed() {
    printf '%s\n' "$OUT" | awk '
        /^(Forbidden in added lines|New parser diff lines call legacy)/ { on = 1; next }
        on && /^$/ { if (seen) { on = 0; seen = 0 }; next }
        on { seen = 1; print }
    '
}
expect_listed() {
    local got
    got="$(listed)"
    if [ "$got" = "$2" ]; then ok "$1"; else fail "$1 (listed:
$got
expected:
$2)"; fi
}
# $1 = gate script name. A repo holding that gate and the added-line helper.
new_fixture() {
    GATE="$1"
    FIXTURE="$(mktemp -d "${TMPDIR:-/tmp}/diff-gates.XXXXXX")"
    FIXTURES+=("$FIXTURE")
    mkdir -p "$FIXTURE/scripts/lib"
    cp "$REPO_ROOT/scripts/$GATE" "$FIXTURE/scripts/"
    cp "$REPO_ROOT/scripts/lib/added-lines.sh" \
       "$REPO_ROOT/scripts/lib/added-lines.py" \
       "$REPO_ROOT/scripts/lib/added_lines_tests.py" "$FIXTURE/scripts/lib/"
    git -C "$FIXTURE" init -q
    git -C "$FIXTURE" config user.email fixture@example.invalid
    git -C "$FIXTURE" config user.name 'diff-gate fixture'
}
# $1 = path, remaining args = its lines.
put() {
    local path="$FIXTURE/$1"
    shift
    mkdir -p "$(dirname "$path")"
    printf '%s\n' "$@" > "$path"
}
move() { mkdir -p "$(dirname "$FIXTURE/$2")" && git -C "$FIXTURE" mv "$1" "$2"; }
commit() {
    git -C "$FIXTURE" add -A
    git -C "$FIXTURE" commit -q --no-verify -m "$1"
}
commit_base() { commit baseline; BASE="$(git -C "$FIXTURE" rev-parse HEAD)"; }
run_gate() {
    OUT="$(cd "$FIXTURE" && "$BASH_BIN" "scripts/$GATE" "$BASE" 2>&1)"
    RC=$?
}
# Fail only the matcher preprocessor, before grep receives any input.
run_gate_with_match_preprocessing_failure() {
    put bin/sed '#!/bin/bash' \
        'if [ "${1:-}" = "s/^/+/" ]; then exit 1; fi' 'exec /usr/bin/sed "$@"'
    chmod +x "$FIXTURE/bin/sed"
    PATH="$FIXTURE/bin:$PATH" run_gate
}
# $1 = label. Run after a planted violation is committed past BASE.
expect_base_refused() {
    local real="$BASE"
    run_gate; expect_rc "$1: the real base sees the planted line" 1
    local expected_listed
    expected_listed="$(listed)"
    BASE=':/baseline'; run_gate
    expect_rc "$1: a valid commit-message selector preserves the verdict" 1
    if [ "$(listed)" = "$expected_listed" ]; then
        ok "$1: a valid commit-message selector preserves the listed violation"
    else
        fail "$1: a valid commit-message selector preserves the listed violation"
    fi
    BASE=nosuchref; run_gate
    expect_rc "$1: an unresolvable base fails closed" 2
    expect_out "$1: the refusal names the base" "base ref 'nosuchref' does not resolve to a commit"
    BASE="$real"
}
# shellcheck disable=SC2016 # $BASH_VERSION expands in the child shell.
printf 'driving the real diff gates under %s (%s)\n' "$BASH_BIN" "$("$BASH_BIN" -c 'echo "$BASH_VERSION"')"

# --- check-parser-combinators.sh: family (A) -------------------------------
# Gates G and H run first on every invocation: G needs its three router
# contexts in oracle.rs, H its detector, seam suite and an (empty) ledger, and
# the detector's import reads game/mod.rs. $1, when given, is where oracle.rs
# starts (default: Gate G's path).
parser_fixture() {
    local oracle="${1:-crates/phase-parser/src/parser/oracle.rs}"
    new_fixture check-parser-combinators.sh
    cp "$REPO_ROOT/scripts/zone_authority_census.py" "$FIXTURE/scripts/"
    cp "$REPO_ROOT/scripts/lib/detect-residue-discards.py" \
       "$REPO_ROOT/scripts/lib/detect_residue_discards_tests.py" \
       "$REPO_ROOT/scripts/lib/detect-cross-product-alts.py" \
       "$REPO_ROOT/scripts/lib/detect_cross_product_alts_tests.py" "$FIXTURE/scripts/lib/"
    mkdir -p "$FIXTURE/crates/engine/src/game"
    cp "$REPO_ROOT/crates/engine/src/game/mod.rs" "$FIXTURE/crates/engine/src/game/"
    put "$oracle" \
        'fn parse_oracle_ir() {' '}' \
        'fn is_semicolon_keyword_line() {' '}' \
        'fn is_spell_resolution_instruction_line() {' '}'
    put scripts/residue-ratchet.txt '# fixture ledger: no residue'
}
P_FROZEN='fn frozen(t: &str) -> Option<&str> { t.strip_prefix("when ") }'
P_PLANTED='fn planted(t: &str) -> Option<(&str, &str)> { t.split_once(", ") }'

parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_FROZEN" 'fn other() {}'
commit_base
move crates/engine/src/parser/clause.rs crates/engine/src/parser/clause/mod.rs
commit rename
run_gate
expect_rc 'parser: whole-file rename of a frozen line passes' 0
expect_out 'parser: the rename was scanned' 'Gate A: scanned 1 file(s)'
expect_out 'parser: the rename reaches Gate A PASS' 'Gate A PASS head='
printf '%s\n' "$P_PLANTED" >> "$FIXTURE/crates/engine/src/parser/clause/mod.rs"
commit planted
run_gate
expect_rc 'parser: rename plus a planted line fails' 1
expect_listed 'parser: only the planted line is listed' "  crates/engine/src/parser/clause/mod.rs:
    $P_PLANTED"

parser_fixture
put crates/engine/src/parser/clause_tests.rs 'fn t() {}' "$P_FROZEN"
put crates/engine/src/parser/clause.rs 'fn other() {}'
commit_base
put crates/engine/src/parser/clause_tests.rs 'fn t() {}'
put crates/engine/src/parser/clause.rs 'fn other() {}' "$P_FROZEN"
commit 'move out of a test file'
run_gate
expect_rc 'parser: a line moved out of an excluded *_tests.rs file fails' 1
expect_listed 'parser: the line moved out of the excluded file is listed' "  crates/engine/src/parser/clause.rs:
    $P_FROZEN"

# The AST-layer grammar module is in the gate's scope: a line moved into it from
# the parser is a move, a line planted in it is listed, and other types/ files
# stay outside the gate's view.
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_FROZEN" 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
put crates/engine/src/types/text_grammar.rs "$P_FROZEN"
commit 'move into the grammar module'
run_gate
expect_rc 'parser: a line moved into types/text_grammar.rs passes' 0
expect_out 'parser: types/text_grammar.rs was scanned' 'Gate A: scanned 2 file(s)'
printf '%s\n' "$P_PLANTED" >> "$FIXTURE/crates/engine/src/types/text_grammar.rs"
commit planted
run_gate
expect_rc 'parser: a line planted in types/text_grammar.rs fails' 1
expect_listed 'parser: only the line planted in the grammar module is listed' "  crates/engine/src/types/text_grammar.rs:
    $P_PLANTED"
put crates/engine/src/types/other.rs "$P_PLANTED"
commit 'plant outside the grammar module'
run_gate
expect_listed 'parser: a line planted in another types/ file is not listed' "  crates/engine/src/types/text_grammar.rs:
    $P_PLANTED"

# The AST layer's crate (crates/phase-ast) holds the grammar module after the
# move, and its path is in scope beside the old one: a whole-file rename, an A3
# split and a function moved into it are moves, a line planted at the new path
# is listed, and other phase-ast types/ files stay outside the gate's view.
parser_fixture
put crates/engine/src/types/text_grammar.rs 'use super::*;' "$P_FROZEN" 'fn other() {}'
commit_base
move crates/engine/src/types/text_grammar.rs crates/phase-ast/src/types/text_grammar.rs
commit 'rename into phase-ast'
run_gate
expect_rc 'parser: whole-file rename of text_grammar.rs into phase-ast passes' 0
expect_out 'parser: the phase-ast rename reaches Gate A PASS' 'Gate A PASS head='
printf '%s\n' "$P_PLANTED" >> "$FIXTURE/crates/phase-ast/src/types/text_grammar.rs"
commit planted
run_gate
expect_rc 'parser: a line planted in phase-ast text_grammar.rs fails' 1
expect_listed 'parser: only the line planted in the phase-ast grammar module is listed' "  crates/phase-ast/src/types/text_grammar.rs:
    $P_PLANTED"
put crates/phase-ast/src/types/other.rs "$P_PLANTED"
commit 'plant outside the phase-ast grammar module'
run_gate
expect_listed 'parser: a line planted in another phase-ast types/ file is not listed' "  crates/phase-ast/src/types/text_grammar.rs:
    $P_PLANTED"

parser_fixture
put crates/engine/src/types/text_grammar.rs 'use super::*;' "$P_FROZEN" 'fn other() {}'
commit_base
put crates/engine/src/types/text_grammar.rs 'use super::*;' 'fn other() {}'
put crates/phase-ast/src/types/text_grammar.rs 'use super::*;' "$P_FROZEN"
commit 'split text_grammar.rs into phase-ast'
run_gate
expect_rc 'parser: an A3 split of text_grammar.rs into phase-ast passes' 0
expect_out 'parser: both grammar module halves were scanned' 'Gate A: scanned 2 file(s)'

parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_FROZEN" 'fn other() {}'
put crates/phase-ast/src/types/text_grammar.rs 'fn existing() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
put crates/phase-ast/src/types/text_grammar.rs 'fn existing() {}' "$P_FROZEN"
commit 'move into the phase-ast grammar module'
run_gate
expect_rc 'parser: a line moved into phase-ast text_grammar.rs passes' 0
expect_out 'parser: phase-ast text_grammar.rs was scanned' 'Gate A: scanned 2 file(s)'

# The parser's crate (crates/phase-parser) holds the parser after the move, and
# its path is in scope beside the old one: a whole-file rename is a move, a line
# planted at the new path is listed, and the crate's lib.rs stays outside the
# gate's view.
parser_fixture crates/engine/src/parser/oracle.rs
printf '%s\n' "$P_FROZEN" >> "$FIXTURE/crates/engine/src/parser/oracle.rs"
commit_base
move crates/engine/src/parser/oracle.rs crates/phase-parser/src/parser/oracle.rs
commit 'rename into phase-parser'
run_gate
expect_rc 'parser: whole-file rename of oracle.rs into phase-parser passes' 0
expect_out 'parser: the phase-parser rename reaches Gate A PASS' 'Gate A PASS head='
printf '%s\n' "$P_PLANTED" >> "$FIXTURE/crates/phase-parser/src/parser/oracle.rs"
commit planted
run_gate
expect_rc 'parser: phase-parser rename plus a planted line fails' 1
expect_listed 'parser: only the line planted in phase-parser oracle.rs is listed' "  crates/phase-parser/src/parser/oracle.rs:
    $P_PLANTED"
put crates/phase-parser/src/lib.rs "$P_PLANTED"
commit 'plant in the phase-parser lib.rs'
run_gate
expect_listed 'parser: a line planted in phase-parser lib.rs is not listed' "  crates/phase-parser/src/parser/oracle.rs:
    $P_PLANTED"

# The allow-noncombinator lookup reads each candidate's own recorded line, so
# an added line whose text duplicates an annotated one is not exempted by it.
P_ALLOW='// allow-noncombinator: fixture exemption'
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_ALLOW" "$P_FROZEN" 'fn other() {}'
commit_base
printf '%s\n' "$P_FROZEN" >> "$FIXTURE/crates/engine/src/parser/clause.rs"
commit 'duplicate an annotated line'
run_gate
expect_rc 'parser: an unannotated duplicate of an annotated line fails' 1
expect_listed 'parser: only the unannotated duplicate is listed' "  crates/engine/src/parser/clause.rs:
    $P_FROZEN"
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_FROZEN" "$P_PLANTED" "$P_ALLOW" "$P_FROZEN" 'fn other() {}'
commit 'plant a bare duplicate before an annotated duplicate'
run_gate
expect_rc 'parser: a bare copy before an annotated duplicate fails' 1
expect_listed 'parser: neither first nor last duplicate supplies both exemptions' "  crates/engine/src/parser/clause.rs:
    $P_FROZEN
    $P_PLANTED"
# Distinct texts above and below the annotation make its direction visible.
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_PLANTED" "$P_ALLOW" "$P_FROZEN" 'fn other() {}'
commit 'plant around an annotation'
run_gate
expect_rc 'parser: the line above an annotation fails' 1
expect_listed 'parser: the annotation exempts the line below it, not above' "  crates/engine/src/parser/clause.rs:
    $P_PLANTED"
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_PLANTED $P_ALLOW" 'fn other() {}' "$P_FROZEN"
commit 'plant a same-line annotation'
run_gate
expect_rc 'parser: an unannotated line beside a same-line annotation fails' 1
expect_listed 'parser: a same-line annotation exempts its own line' "  crates/engine/src/parser/clause.rs:
    $P_FROZEN"

# Under --cached the recorded lines index the staged blob, so the annotation is
# read there, not from a working tree whose unstaged edit shifted the lines.
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_ALLOW" "$P_PLANTED" 'fn other() {}' "$P_FROZEN"
git -C "$FIXTURE" add -A
put crates/engine/src/parser/clause.rs 'fn shifted() {}' 'use super::*;' "$P_ALLOW" "$P_PLANTED" 'fn other() {}' "$P_FROZEN"
BASE="$(git -C "$FIXTURE" rev-parse HEAD)"
run_gate
expect_out 'parser cached: the staged index is scanned' 'staged index vs'
expect_rc 'parser cached: an unannotated staged line fails' 1
expect_listed 'parser cached: the annotation is read from the index' "  crates/engine/src/parser/clause.rs:
    $P_FROZEN"

# A pattern grep cannot run is no verdict, not a clean scan.
parser_fixture
sed 's/^FORBIDDEN_METHODS=.*/FORBIDDEN_METHODS='"'"'('"'"'/' "$FIXTURE/scripts/$GATE" > "$FIXTURE/scripts/$GATE.new" \
    && mv "$FIXTURE/scripts/$GATE.new" "$FIXTURE/scripts/$GATE"
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_PLANTED" 'fn other() {}'
commit planted
run_gate
expect_rc 'parser: a failed pattern match fails the gate with no verdict' 2
expect_out 'parser: the failed match is reported' 'added-line match failed'
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_PLANTED" 'fn other() {}'
commit planted
run_gate_with_match_preprocessing_failure
expect_rc 'parser: a failed preprocessor fails the gate with no verdict' 2
expect_out 'parser: the failed preprocessor is reported' 'added-line match failed'

# --- check-engine-authorities.sh: family (A) -------------------------------
# Sections (B0)-(C) and (F0)-(F) are full-tree censuses of the real engine. Here
# they are stubs that pass, so section (A), the diff-based one, decides the exit.
authority_fixture() {
    local census
    new_fixture check-engine-authorities.sh
    for census in zone_authority_census_tests.py zone_authority_census.py \
                  draw_replacement_census.py engine_route_census_tests.py \
                  engine_route_census.py; do
        put "scripts/$census" '# fixture stub: this suite drives section (A) only'
    done
}
A_FROZEN='fn flies(o: &GameObject) -> bool { o.keywords.contains(&Keyword::Flying) }'
A_PLANTED='fn any_kw(o: &GameObject) -> bool { o.keywords.iter().any(|k| k.is_evasion()) }'

authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' "$A_FROZEN" 'fn other() {}'
commit_base
move crates/engine/src/game/combat.rs crates/engine/src/game/combat/mod.rs
commit rename
run_gate
expect_rc 'authority: whole-file rename of a frozen line passes' 0
printf '%s\n' "$A_PLANTED" >> "$FIXTURE/crates/engine/src/game/combat/mod.rs"
commit planted
run_gate
expect_rc 'authority: rename plus a planted line fails' 1
expect_listed 'authority: only the planted line is listed' "  crates/engine/src/game/combat/mod.rs:
    $A_PLANTED"
expect_base_refused authority
A_BASE="$BASE"
BASE="$(git -C "$FIXTURE" rev-parse "$BASE^{tree}")"
run_gate
expect_rc 'authority: a base naming a tree, not a commit, fails closed' 2
BASE="$A_BASE"

# D-3: an excluded authority file is outside the gate's view, so its deletions
# exempt nothing. As a post-filter allowlist the file would be in the view, and
# this move would pass.
authority_fixture
put crates/engine/src/game/keywords.rs 'use super::*;' "$A_FROZEN"
put crates/engine/src/game/combat.rs 'use super::*;'
commit_base
put crates/engine/src/game/keywords.rs 'use super::*;'
put crates/engine/src/game/combat.rs 'use super::*;' "$A_FROZEN"
commit 'move out of the authority'
run_gate
expect_rc 'authority: a line moved out of excluded game/keywords.rs fails' 1
expect_listed 'authority: the line moved out of keywords.rs is listed' "  crates/engine/src/game/combat.rs:
    $A_FROZEN"

# crates/phase-ast/src is in the gate's scope beside crates/engine/src: the AST
# move's whole-file renames, A3 splits and function moves are moves, and a line
# planted in phase-ast is listed.
authority_fixture
put crates/engine/src/types/ability.rs 'use super::*;' "$A_FROZEN" 'fn other() {}'
commit_base
move crates/engine/src/types/ability.rs crates/phase-ast/src/types/ability.rs
commit 'rename into phase-ast'
run_gate
expect_rc 'authority: whole-file rename into phase-ast passes' 0
printf '%s\n' "$A_PLANTED" >> "$FIXTURE/crates/phase-ast/src/types/ability.rs"
commit planted
run_gate
expect_rc 'authority: a line planted in phase-ast fails' 1
expect_listed 'authority: only the line planted in phase-ast is listed' "  crates/phase-ast/src/types/ability.rs:
    $A_PLANTED"

authority_fixture
put crates/engine/src/types/ability.rs 'use super::*;' "$A_FROZEN" 'fn other() {}'
commit_base
put crates/engine/src/types/ability.rs 'use super::*;' 'fn other() {}'
put crates/phase-ast/src/types/ability.rs 'use super::*;' "$A_FROZEN"
commit 'split ability.rs into phase-ast'
run_gate
expect_rc 'authority: an A3 split into phase-ast passes' 0

authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' "$A_FROZEN"
put crates/phase-ast/src/types/ability.rs 'fn existing() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;'
put crates/phase-ast/src/types/ability.rs 'fn existing() {}' "$A_FROZEN"
commit 'move into phase-ast'
run_gate
expect_rc 'authority: a line moved into an existing phase-ast file passes' 0

# crates/phase-parser/src is in the gate's scope beside crates/engine/src: the
# parser move's whole-file renames are moves, and a line planted in phase-parser
# is listed.
authority_fixture
put crates/engine/src/parser/oracle.rs 'use super::*;' "$A_FROZEN" 'fn other() {}'
commit_base
move crates/engine/src/parser/oracle.rs crates/phase-parser/src/parser/oracle.rs
commit 'rename into phase-parser'
run_gate
expect_rc 'authority: whole-file rename into phase-parser passes' 0
printf '%s\n' "$A_PLANTED" >> "$FIXTURE/crates/phase-parser/src/parser/oracle.rs"
commit planted
run_gate
expect_rc 'authority: a line planted in phase-parser fails' 1
expect_listed 'authority: only the line planted in phase-parser is listed' "  crates/phase-parser/src/parser/oracle.rs:
    $A_PLANTED"

# The allow-raw-authority lookup reads each candidate's own recorded line.
A_ALLOW='// allow-raw-authority: fixture exemption'
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' "$A_ALLOW" "$A_FROZEN" 'fn other() {}'
commit_base
printf '%s\n' "$A_FROZEN" >> "$FIXTURE/crates/engine/src/game/combat.rs"
commit 'duplicate an annotated line'
run_gate
expect_rc 'authority: an unannotated duplicate of an annotated line fails' 1
expect_listed 'authority: only the unannotated duplicate is listed' "  crates/engine/src/game/combat.rs:
    $A_FROZEN"
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_FROZEN" "$A_PLANTED" "$A_ALLOW" "$A_FROZEN" 'fn other() {}'
commit 'plant a bare duplicate before an annotated duplicate'
run_gate
expect_rc 'authority: a bare copy before an annotated duplicate fails' 1
expect_listed 'authority: neither first nor last duplicate supplies both exemptions' "  crates/engine/src/game/combat.rs:
    $A_FROZEN
    $A_PLANTED"
# Distinct texts above and below the annotation make its direction visible.
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_PLANTED" "$A_ALLOW" "$A_FROZEN" 'fn other() {}'
commit 'plant around an annotation'
run_gate
expect_rc 'authority: the line above an annotation fails' 1
expect_listed 'authority: the annotation exempts the line below it, not above' "  crates/engine/src/game/combat.rs:
    $A_PLANTED"
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_PLANTED $A_ALLOW" 'fn other() {}' "$A_FROZEN"
commit 'plant a same-line annotation'
run_gate
expect_rc 'authority: an unannotated line beside a same-line annotation fails' 1
expect_listed 'authority: a same-line annotation exempts its own line' "  crates/engine/src/game/combat.rs:
    $A_FROZEN"

# Under --cached the annotation is read from the staged blob the recorded lines
# index, not from a working tree whose unstaged edit shifted the lines.
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_ALLOW" "$A_PLANTED" "$A_FROZEN" 'fn other() {}'
git -C "$FIXTURE" add -A
put crates/engine/src/game/combat.rs 'fn shifted() {}' 'use super::*;' "$A_ALLOW" "$A_PLANTED" "$A_FROZEN" 'fn other() {}'
BASE="$(git -C "$FIXTURE" rev-parse HEAD)"
run_gate
expect_rc 'authority cached: an unannotated staged line fails' 1
expect_listed 'authority cached: the annotation is read from the index' "  crates/engine/src/game/combat.rs:
    $A_FROZEN"

# A pattern grep cannot run is no verdict, not a clean scan.
authority_fixture
sed 's/^FORBIDDEN_KEYWORD_QUERY=.*/FORBIDDEN_KEYWORD_QUERY='"'"'('"'"'/' "$FIXTURE/scripts/$GATE" > "$FIXTURE/scripts/$GATE.new" \
    && mv "$FIXTURE/scripts/$GATE.new" "$FIXTURE/scripts/$GATE"
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_PLANTED" 'fn other() {}'
commit planted
run_gate
expect_rc 'authority: a failed pattern match fails the gate with no verdict' 2
expect_out 'authority: the failed match is reported' 'added-line match failed'
authority_fixture
put crates/engine/src/game/combat.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/game/combat.rs 'use super::*;' "$A_PLANTED" 'fn other() {}'
commit planted
run_gate_with_match_preprocessing_failure
expect_rc 'authority: a failed preprocessor fails the gate with no verdict' 2
expect_out 'authority: the failed preprocessor is reported' 'added-line match failed'

# --- check-test-card-data-load.sh -------------------------------------------
C_FROZEN='    let db = CardDatabase::from_export(Path::new("../../client/public/card-data.json"));'
C_PLANTED='    let raw = std::fs::read_to_string("../../client/public/card-data.json");'

new_fixture check-test-card-data-load.sh
put crates/engine/tests/integration/combat.rs 'fn load() {' "$C_FROZEN" '}'
commit_base
move crates/engine/tests/integration/combat.rs crates/engine/tests/integration/combat_damage.rs
commit rename
run_gate
expect_rc 'card-data: whole-file rename of a frozen load passes' 0
put crates/engine/tests/integration/combat_damage.rs 'fn load() {' "$C_FROZEN" '}' 'fn load_raw() {' "$C_PLANTED" '}'
commit planted
run_gate
expect_rc 'card-data: rename plus a planted load fails' 1
expect_listed 'card-data: only the planted load is listed, at its line' "  crates/engine/tests/integration/combat_damage.rs:5:$C_PLANTED"
expect_base_refused card-data

new_fixture check-test-card-data-load.sh
put crates/engine/tests/integration/support.rs 'fn load() {' "$C_FROZEN" '}'
put crates/engine/tests/integration/combat.rs 'fn other() {}'
commit_base
put crates/engine/tests/integration/support.rs 'fn load() {' '}'
put crates/engine/tests/integration/combat.rs 'fn other() {}' "$C_FROZEN"
commit 'move out of support.rs'
run_gate
expect_rc 'card-data: a load moved out of excluded support.rs fails' 1
expect_listed 'card-data: the load moved out of support.rs is listed' "  crates/engine/tests/integration/combat.rs:2:$C_FROZEN"

# crates/phase-ast/src is in the gate's scope: the AST move's whole-file renames,
# A3 splits and function moves are moves, and a load planted in phase-ast is
# listed.
new_fixture check-test-card-data-load.sh
put crates/engine/src/types/ability.rs 'fn load() {' "$C_FROZEN" '}'
commit_base
move crates/engine/src/types/ability.rs crates/phase-ast/src/types/ability.rs
commit 'rename into phase-ast'
run_gate
expect_rc 'card-data: whole-file rename into phase-ast passes' 0
put crates/phase-ast/src/types/ability.rs 'fn load() {' "$C_FROZEN" '}' 'fn load_raw() {' "$C_PLANTED" '}'
commit planted
run_gate
expect_rc 'card-data: a load planted in phase-ast fails' 1
expect_listed 'card-data: only the load planted in phase-ast is listed, at its line' "  crates/phase-ast/src/types/ability.rs:5:$C_PLANTED"

new_fixture check-test-card-data-load.sh
put crates/engine/src/types/ability.rs 'fn load() {' "$C_FROZEN" '}' 'fn other() {}'
commit_base
put crates/engine/src/types/ability.rs 'fn other() {}'
put crates/phase-ast/src/types/ability.rs 'fn load() {' "$C_FROZEN" '}'
commit 'split ability.rs into phase-ast'
run_gate
expect_rc 'card-data: an A3 split into phase-ast passes' 0

new_fixture check-test-card-data-load.sh
put crates/engine/tests/integration/combat.rs 'fn load() {' "$C_FROZEN" '}' 'fn other() {}'
put crates/phase-ast/src/types/ability.rs 'fn existing() {}'
commit_base
put crates/engine/tests/integration/combat.rs 'fn other() {}'
put crates/phase-ast/src/types/ability.rs 'fn existing() {}' 'fn load() {' "$C_FROZEN" '}'
commit 'move into phase-ast'
run_gate
expect_rc 'card-data: a load moved into an existing phase-ast file passes' 0

# crates/phase-parser/src is in the gate's scope: the parser move's whole-file
# renames are moves, and a load planted in phase-parser is listed.
new_fixture check-test-card-data-load.sh
put crates/engine/src/parser/oracle.rs 'fn load() {' "$C_FROZEN" '}'
commit_base
move crates/engine/src/parser/oracle.rs crates/phase-parser/src/parser/oracle.rs
commit 'rename into phase-parser'
run_gate
expect_rc 'card-data: whole-file rename into phase-parser passes' 0
put crates/phase-parser/src/parser/oracle.rs 'fn load() {' "$C_FROZEN" '}' 'fn load_raw() {' "$C_PLANTED" '}'
commit planted
run_gate
expect_rc 'card-data: a load planted in phase-parser fails' 1
expect_listed 'card-data: only the load planted in phase-parser is listed, at its line' "  crates/phase-parser/src/parser/oracle.rs:5:$C_PLANTED"

# Under --cached the annotation above a load is read from the staged blob the
# recorded line indexes, not from a working tree shifted by an unstaged edit.
new_fixture check-test-card-data-load.sh
put crates/engine/tests/integration/combat.rs 'fn other() {}'
commit_base
put crates/engine/tests/integration/combat.rs 'fn other() {}' \
    'fn load() {' '// allow-full-card-db: fixture' "$C_PLANTED" '}' 'fn raw() {' "$C_PLANTED" '}'
git -C "$FIXTURE" add -A
put crates/engine/tests/integration/combat.rs 'fn shifted() {}' 'fn other() {}' \
    'fn load() {' '// allow-full-card-db: fixture' "$C_PLANTED" '}' 'fn raw() {' "$C_PLANTED" '}'
BASE="$(git -C "$FIXTURE" rev-parse HEAD)"
run_gate
expect_rc 'card-data cached: an unannotated staged load fails' 1
expect_listed 'card-data cached: the annotation is read from the index' "  crates/engine/tests/integration/combat.rs:7:$C_PLANTED"

# --- check-legacy-quantity-callsites.sh ---------------------------------------
# Its embedded seam check reads five hardcoded seam files and requires each
# named function to exist, so the fixture holds a stub of each.
legacy_fixture() {
    new_fixture check-legacy-quantity-callsites.sh
    put crates/phase-parser/src/parser/oracle_effect/imperative.rs 'fn try_parse_roll_die_with_modifier() {}'
    put crates/phase-parser/src/parser/oracle_effect/lower.rs 'fn parse_dynamic_counter_suffix_body() {}'
    put crates/phase-parser/src/parser/oracle_effect/mod.rs \
        'fn try_parse_gain_energy() {}' 'fn parse_dynamic_energy_unless_cost() {}' 'fn parse_where_x_is() {}'
    put crates/phase-parser/src/parser/oracle_effect/search.rs 'fn parse_highest_mana_value_library_suffix() {}'
    put crates/phase-parser/src/parser/oracle_replacement.rs 'fn parse_enters_with_where_x_suffix() {}'
}
L_FROZEN='fn amount(t: &str) -> Option<QuantityRef> { parse_quantity_ref(t) }'
L_PLANTED='fn each(t: &str) -> Option<QuantityExpr> { parse_for_each_clause(t) }'

legacy_fixture
put crates/engine/src/parser/oracle_cost.rs 'use super::*;' "$L_FROZEN"
commit_base
move crates/engine/src/parser/oracle_cost.rs crates/engine/src/parser/oracle_cost/mod.rs
commit rename
run_gate
expect_rc 'legacy-quantity: whole-file rename of a frozen call passes' 0
printf '%s\n' "$L_PLANTED" >> "$FIXTURE/crates/engine/src/parser/oracle_cost/mod.rs"
commit planted
run_gate
expect_rc 'legacy-quantity: rename plus a planted call fails' 1
expect_listed 'legacy-quantity: only the planted call is listed' "  crates/engine/src/parser/oracle_cost/mod.rs:
    +$L_PLANTED"
expect_base_refused legacy-quantity

# crates/phase-parser/src/parser is in the gate's scope beside the old path: the
# parser move's whole-file renames are moves, and a call planted at the new path
# is listed.
legacy_fixture
put crates/engine/src/parser/oracle_cost.rs 'use super::*;' "$L_FROZEN"
commit_base
move crates/engine/src/parser/oracle_cost.rs crates/phase-parser/src/parser/oracle_cost.rs
commit 'rename into phase-parser'
run_gate
expect_rc 'legacy-quantity: whole-file rename into phase-parser passes' 0
printf '%s\n' "$L_PLANTED" >> "$FIXTURE/crates/phase-parser/src/parser/oracle_cost.rs"
commit planted
run_gate
expect_rc 'legacy-quantity: a call planted in phase-parser fails' 1
expect_listed 'legacy-quantity: only the call planted in phase-parser is listed' "  crates/phase-parser/src/parser/oracle_cost.rs:
    +$L_PLANTED"


# --- check-parser-combinators.sh: family (D) detector failure --------------
# A detector that cannot run is an INSTRUMENT error, not "no findings": before
# #10351 the call was `... || true` with stderr discarded, so any detector
# failure (an import error, a malformed record) silently passed the gate. The
# stub below stands in for that failure and the gate must fail loud.
P_BENIGN='fn added_by_the_fixture() { let _ = 1; }'
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
# The (D0) seam suite imports the detector; stub that too so the ONLY failure is family D.
put scripts/lib/detect_cross_product_alts_tests.py 'import sys' 'sys.exit(0)'
put scripts/lib/detect-cross-product-alts.py \
    'import sys' \
    'sys.stderr.write("stub detector: cannot import zone_authority_census\n")' \
    'sys.exit(3)'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_BENIGN" 'fn other() {}'
commit 'added parser line'
run_gate
expect_rc 'parser: a family-D detector failure fails the gate' 1
expect_out 'parser: the detector failure names the file' \
    'crates/engine/src/parser/clause.rs: family D cross-product detector failed'
expect_out 'parser: the detector failure reports its exit code' 'failed (exit 3)'
expect_out 'parser: the detector failure surfaces the detector stderr' \
    'stub detector: cannot import zone_authority_census'

# Exit 0 with empty output is still "no findings": the same fixture with the
# real detector passes, which keeps the passing format unchanged.
parser_fixture
put crates/engine/src/parser/clause.rs 'use super::*;' 'fn other() {}'
commit_base
put crates/engine/src/parser/clause.rs 'use super::*;' "$P_BENIGN" 'fn other() {}'
commit 'added parser line'
run_gate
expect_rc 'parser: a clean family-D run still passes' 0
expect_out 'parser: the clean run reaches Gate A PASS' 'Gate A PASS head='

# --- added-lines.sh -----------------------------------------------------------
# Matches past the argv size bound are all kept; the child builds its records
# in-process because passing them as argv would hit that bound first.
read -r -d '' LARGE_STREAM <<'EOF'
. "$1"
recs=$(awk 'BEGIN{for(i=1;i<=340000;i++) printf "%d\t%s\n", i, (i%2 ? "o.keywords.contains(&k)" : "o.other()")}')
got=$(added_lines_grep "$recs" '^\+.*\.keywords\.(contains|iter)\(') || exit
[ "$got" = "$(printf '%s\n' "$recs" | awk 'NR % 2')" ] || { echo "kept $(printf '%s\n' "$got" | wc -l) records"; exit 3; }
EOF
OUT="$("$BASH_BIN" -c "$LARGE_STREAM" _ "$REPO_ROOT/scripts/lib/added-lines.sh" 2>&1)"
RC=$?
expect_rc 'added-lines: a match stream past the argv bound is kept whole' 0

printf '\n%d passed, %d failed\n' "$PASS" "$FAIL"
[ "$FAIL" -eq 0 ]
